import { useEffect, useState } from 'react';
import { fetchRoutingMode } from '../../shared/api';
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

// What each group of Settings is set to now, in a word or two, beside its name. Read once as Settings opens. A value that cannot be read is
// left out: a blank says nothing, a guess would say something wrong.

export interface GroupValue { text: string; warn?: boolean }
type Read = Partial<Record<'signIn' | 'style' | 'agent' | 'routing', string>> & { devices?: number };

export function useSettingsValues(theme: ReturnType<typeof useTheme>, on: boolean): Partial<Record<SettingsGroupId, GroupValue>> {
  const t = useT();
  const isAdmin = useSession().user.role === 'admin';
  const cli = useFeature('cliSignIn').on;
  const [read, setRead] = useState<Read>({});
  useEffect(() => {
    if (!on) return undefined;
    let live = true;
    const put = (part: Read) => { if (live) setRead((r) => ({ ...r, ...part })); };
    const skip = () => undefined;
    void fetchInstructions().then((v) => put({ style: v.style })).catch(skip);
    // Only the mode the server says is in force. Switched off or not chosen says nothing about where a reply runs, so it stays blank.
    void fetchRoutingMode().then((v) => put({ routing: v.enabled === true ? v.mode ?? undefined : undefined })).catch(skip);
    void listDevices().then((v) => put({ devices: v.length })).catch(skip);
    if (isAdmin) void fetchAgentStatus().then((v) => { if (v.kind === 'status') put({ agent: v.status.state }); }).catch(skip);
    return () => { live = false; };
  }, [on, isAdmin]);
  useEffect(() => {
    if (!on || !cli) return undefined;
    let live = true;
    void fetchCliProviders().then((list) => {
      if (live) setRead((r) => ({ ...r, signIn: list.some((p) => p.state === 'needs_attention') ? 'attention' : list.some((p) => p.state === 'signed_in') ? 'in' : 'out' }));
    }).catch(() => undefined);
    return () => { live = false; };
  }, [on, cli]);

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
  if (read.devices) out.system = { text: t.plural('settings.value.devices', read.devices) };
  return out;
}
