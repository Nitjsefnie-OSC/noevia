import { useCallback, useEffect, useState } from 'react';
import { fetchProviders } from '../../shared/api';
import type { CliProvider } from '../../shared/cli-providers-api';
import { fetchHarnesses, isHarnessesMissing, type Harness } from '../../shared/harnesses-api';
import type { Provider } from '../../shared/types';
import { signInGives, type Read, type SignInGives } from '../lib/sign-in-gives';
import { useAiAvailable, useAiProbeSettled } from './ai-availability';
import { useFeature } from './features';

/** What each signed-in account gives (lib/sign-in-gives.ts), read once for every row of a page. Nothing is asked while the page has no accounts to show. */
export function useSignInGives(providers: readonly CliProvider[]): { of: (p: CliProvider) => SignInGives | null; rows: Read<Provider[]>; again: () => void } {
  const available = useAiAvailable();
  const settled = useAiProbeSettled();
  const chatsOn = available || (settled ? false : null);
  const codeFlag = useFeature('codeHarness');
  const key = providers.map((p) => `${p.cli}${p.state === 'signed_in' ? '+' : '-'}${p.enabled ? '' : 'off'}`).join(',');
  const [tick, setTick] = useState(0);
  // Kept with the accounts it was read for: a list from before a sign-in says nothing about the new account.
  const [rows, setRows] = useState<{ key: string; read: Read<Provider[]> }>({ key: '', read: 'loading' });
  const [harnesses, setHarnesses] = useState<{ key: string; read: Read<Harness[] | null> }>({ key: '', read: 'loading' });
  useEffect(() => {
    if (!key) return;
    let live = true;
    fetchProviders().then((r) => { if (live) setRows({ key, read: r?.providers ?? [] }); }, () => { if (live) setRows({ key, read: 'failed' }); });
    return () => { live = false; };
  }, [key, tick]);
  useEffect(() => {
    if (!key.includes('+') || !codeFlag.known) return;
    if (!codeFlag.on) { setHarnesses({ key, read: null }); return; }
    let live = true;
    fetchHarnesses(tick > 0).then((list) => { if (live) setHarnesses({ key, read: list }); }, (e: unknown) => { if (live) setHarnesses({ key, read: isHarnessesMissing(e) ? null : 'failed' }); });
    return () => { live = false; };
  }, [key, tick, codeFlag.known, codeFlag.on]);
  const now = rows.key === key ? rows.read : 'loading';
  const code = harnesses.key === key ? harnesses.read : 'loading';
  return { of: (p) => signInGives(p, now, code, chatsOn), rows: now, again: useCallback(() => setTick((n) => n + 1), []) };
}
