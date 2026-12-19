import { useRef, useState } from 'react';
import {
  createServiceToken,
  revokeServiceToken,
  type CreatedServiceToken,
  type ServiceToken,
} from '../data/service-tokens-api';
import { HERMES_APP_DAYS, nextHermesAppLabel } from '../lib/hermes-app-model';

/** What the Hermes phone app section does with its tokens. It lives with the section, not the card, so the
 *  button on the section's own row can create one. The secret stays in this state until dismissed or unmounted. */
export function useHermesApp(tokens: ServiceToken[] | null, onChanged: () => void) {
  const [created, setCreated] = useState<CreatedServiceToken | null>(null);
  const [failure, setFailure] = useState<{ what: 'create' | 'revoke'; cause: unknown } | null>(null);
  const [busy, setBusy] = useState(false);
  const [neverExpires, setNeverExpires] = useState(false);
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
    /** False until the token list is known: a label must not repeat. */
    ready: tokens !== null && !busy,
    dismiss: () => setCreated(null),
    create: () =>
      run('create', async () => {
        setCreated(
          await createServiceToken({
            label: nextHermesAppLabel((tokens ?? []).map((x) => x.label)),
            scopes: ['workspace:hermes'],
            days: neverExpires ? 'never' : HERMES_APP_DAYS,
          }),
        );
        setNeverExpires(false);
      }),
    revoke: (tok: ServiceToken) =>
      run('revoke', async () => {
        await revokeServiceToken(tok.id);
        if (created?.id === tok.id) setCreated(null);
      }),
  };
}
