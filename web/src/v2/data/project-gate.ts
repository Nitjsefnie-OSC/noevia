import { useContext, useEffect, useState } from 'react';
import { SessionContext } from './session';
import { useFeature } from './features';
import type { FeatureName } from '../../shared/features/api';

export type GateAccess = 'off' | 'checking' | 'allowed' | 'denied';

/** Who sees a project's Research or Browser tab, decided the way classic decides it: the server's feature switch is on, the account is
 *  an administrator, and the server answers this project's own state. Members and a switched-off feature send no request at all. The
 *  first answer is kept (`data`) so the tab does not ask for the same thing a second time when it opens. A failed answer hides the
 *  tab and leaves the rest of the project as it was. */
export function useProjectGate<T>(flag: FeatureName, projectId: string, fetcher: (projectId: string) => Promise<T>): { access: GateAccess; data: T | null } {
  const isAdmin = useContext(SessionContext)?.user.role === 'admin';
  const feature = useFeature(flag);
  const offered = feature.on && isAdmin;
  const [state, setState] = useState<{ projectId: string; access: 'allowed' | 'denied'; data: T | null } | null>(null);
  useEffect(() => {
    setState(null);
    if (!offered) return;
    let live = true;
    fetcher(projectId)
      .then((data) => { if (live) setState({ projectId, access: 'allowed', data }); })
      .catch(() => { if (live) setState({ projectId, access: 'denied', data: null }); });
    return () => { live = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps -- the fetcher is a module function; only the inputs below restart the check
  }, [offered, projectId]);
  if (!feature.known) return { access: 'checking', data: null };
  if (!offered) return { access: 'off', data: null };
  if (!state || state.projectId !== projectId) return { access: 'checking', data: null };
  return { access: state.access, data: state.data };
}
