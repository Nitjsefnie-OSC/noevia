import { useEffect, useRef, useState } from 'react';
import { WRITTEN_EVENT, fetchRoutingMode } from '../../shared/api';
import { fetchCliProviders } from '../../shared/cli-providers-api';
import { fetchInstructions } from '../data/account-data';
import { fetchAgentStatus } from '../data/agent-status';
import { listDevices } from '../data/devices-api';
import { useFeature } from '../data/features';
import { useSession } from '../data/session';
import { useT } from '../i18n';
import '../i18n/account';
import '../i18n/common';
import '../i18n/engine';
import '../i18n/settings';
import type { SettingsGroupId } from '../lib/settings-search';
import type { useTheme } from './theme';

// What each group of Settings is set to now, in a word or two, beside its name. Read as Settings opens, as another page opens, and after a
// save that may change it: from that save until the new answer the value is blank. A value that cannot be read is left out too: a blank says
// nothing, an old or guessed one would say something wrong.

export interface GroupValue { text: string; warn?: boolean }
type Key = 'signIn' | 'style' | 'agent' | 'routing' | 'devices';
type Read = Partial<Record<Key, string | number>>;
/** The writes that may change each value. */
const WRITES: Readonly<Record<Key, RegExp>> = {
  signIn: /^\/api\/cli-providers(\/|$)/,
  style: /^\/api\/account\/instructions$/,
  agent: /^\/api\/agent/,
  routing: /^\/api\/routing-mode(\/|$)/,
  devices: /^\/api\/auth\/(devices|sessions|logout)/,
};

export function useSettingsValues(theme: ReturnType<typeof useTheme>, on: boolean, page: string): Partial<Record<SettingsGroupId, GroupValue>> {
  const t = useT();
  const isAdmin = useSession().user.role === 'admin';
  const cli = useFeature('cliSignIn').on;
  const [read, setRead] = useState<Read>({});
  const newest = useRef<Partial<Record<Key, number>>>({});
  useEffect(() => {
    if (!on) return undefined;
    let live = true;
    const sources: Record<Key, (() => Promise<string | number | undefined>) | null> = {
      style: () => fetchInstructions().then((v) => v.style),
      // Only the mode the server says is in force. Switched off or not chosen says nothing about where a reply runs, so it stays blank.
      routing: () => fetchRoutingMode().then((v) => (v.enabled === true ? v.mode ?? undefined : undefined)),
      devices: () => listDevices().then((v) => v.length),
      agent: isAdmin ? () => fetchAgentStatus().then((v) => (v.kind === 'status' ? v.status.state : undefined)) : null,
      signIn: cli ? () => fetchCliProviders().then((list) => (list.some((p) => p.state === 'needs_attention') ? 'attention' : list.some((p) => p.state === 'signed_in') ? 'in' : 'out')) : null,
    };
    const load = (key: Key) => {
      const get = sources[key];
      if (!get) return;
      const mine = (newest.current[key] ?? 0) + 1;
      newest.current[key] = mine; // an answer to an older question never replaces a newer one
      const put = (value: string | number | undefined) => { if (live && newest.current[key] === mine) setRead((r) => (r[key] === value ? r : { ...r, [key]: value })); };
      get().then(put, () => put(undefined));
    };
    const keys = Object.keys(sources) as Key[];
    keys.forEach(load);
    const written = (e: Event) => {
      const path = String((e as CustomEvent).detail);
      for (const key of keys) if (WRITES[key].test(path)) { setRead((r) => ({ ...r, [key]: undefined })); load(key); }
    };
    window.addEventListener(WRITTEN_EVENT, written);
    return () => { live = false; window.removeEventListener(WRITTEN_EVENT, written); };
  }, [on, isAdmin, cli, page]);

  const { theme: choice, mode } = theme;
  const out: Partial<Record<SettingsGroupId, GroupValue>> = {
    appearance: { text: choice === 'system' ? t('common.system') : mode === 'light' ? t('settings.mode.light') : t('settings.mode.dark') },
  };
  if (read.signIn) out['accounts-ai'] = read.signIn === 'attention' ? { text: t('settings.value.signInAgain'), warn: true } : { text: t(read.signIn === 'in' ? 'ai.cli.status.signedIn' : 'ai.cli.status.signedOut') };
  if (read.style === 'default' || read.style === 'concise' || read.style === 'detailed') out['chat-assistant'] = { text: t(`account.assistant.preset.${read.style}`) };
  if (read.agent === 'idle' || read.agent === 'working' || read.agent === 'paused') out['agents-automation'] = { text: t(`settings.agent.state.${read.agent}`) };
  // A setting of Auto, never a promise about every reply: a project can have its own, and a cloud model or agent picked by hand still uses the cloud.
  const auto = read.routing === 'local' ? t('settings.privacy.modeLocal') : read.routing === 'hybrid' ? t('settings.privacy.modeHybrid') : read.routing === 'cloud' ? t('settings.privacy.modeCloud') : '';
  if (auto) out['privacy-data'] = { text: t('settings.value.auto', { mode: auto }) };
  if (typeof read.devices === 'number' && read.devices > 0) out.system = { text: t.plural('settings.value.devices', read.devices) };
  return out;
}
