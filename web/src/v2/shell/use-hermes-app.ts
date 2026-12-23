import { useRef, useState } from 'react';
import {
  createServiceToken,
  revokeServiceToken,
  setServiceTokenExpiry,
  type CreatedServiceToken,
  type ServiceToken,
  type TokenDays,
} from '../data/service-tokens-api';
import { nextHermesAppLabel } from '../lib/hermes-app-model';
import { HERMES_TOKEN_MAX_DAYS, parseDays } from '../lib/service-tokens-model';

/** What the Hermes phone app section does with its tokens. It lives with the section, not the card, so the
 *  button on the section's own row can create one. The secret stays in this state until dismissed or unmounted. */
export function useHermesApp(tokens: ServiceToken[] | null, onChanged: () => void) {
  const [created, setCreated] = useState<CreatedServiceToken | null>(null);
  const [failure, setFailure] = useState<{ what: 'create' | 'revoke'; cause: unknown } | null>(null);
  const [busy, setBusy] = useState(false);
  const [neverExpires, setNeverExpires] = useState(true);
  const [daysText, setDaysText] = useState(String(HERMES_TOKEN_MAX_DAYS));
  const days: TokenDays | null = neverExpires ? 'never' : parseDays(daysText, HERMES_TOKEN_MAX_DAYS);
  const busyNow = useRef(false);

  const run = async (what: 'create' | 'revoke', work: () => Promise<void>) => {
    if (busyNow.current) return;
    busyNow.current = true;
    setBusy(true);
    setFailure(null);
    try {
      await work();
    } catch (cause) {
      setFailure({ what, cause });
    } finally {
      busyNow.current = false;
      setBusy(false);
      onChanged();
    }
  };

  return {
    created,
    failure,
    busy,
    neverExpires,
    setNeverExpires,
    daysText,
    setDaysText,
    /** False until the token list is known (a label must not repeat), and while the number of days is not one. */
    ready: tokens !== null && !busy && days !== null,
    dismiss: () => setCreated(null),
    create: () =>
      run('create', async () => {
        if (days === null) return;
        setCreated(
          await createServiceToken({
            label: nextHermesAppLabel((tokens ?? []).map((x) => x.label)),
            scopes: ['workspace:hermes'],
            days,
          }),
        );
        setNeverExpires(true);
        setDaysText(String(HERMES_TOKEN_MAX_DAYS));
      }),
    /** Changes when a key ends; the row shows a refusal itself, so it is thrown, not kept in `failure`. */
    saveExpiry: async (tok: ServiceToken, to: TokenDays) => {
      if (busyNow.current) throw new Error('busy');
      busyNow.current = true;
      setBusy(true);
      try {
        const end = await setServiceTokenExpiry(tok.id, to);
        setCreated((made) => (made?.id === tok.id ? { ...made, ...end } : made));
        onChanged();
        return end;
      } finally {
        busyNow.current = false;
        setBusy(false);
      }
    },
    revoke: (tok: ServiceToken) =>
      run('revoke', async () => {
        await revokeServiceToken(tok.id);
        if (created?.id === tok.id) setCreated(null);
      }),
  };
}
