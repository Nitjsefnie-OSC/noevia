import { useContext, useEffect, useState } from 'react';
import { fetchCode } from '../../shared/code/api';
import { SessionContext } from './session';
import { useFeature } from './features';

export interface TaskAccess {
  /** features.codeHarness is on on this server. */
  harnessEnabled: boolean;
  /** The server answered this account's code state for the project (administrators only). */
  canUseCode: boolean;
  repositories: string[];
  /** Task is offered at all: the harness is on and this is an administrator (classic's rule). Everyone else gets plain Chat, no Task option and no hint. */
  offered: boolean;
  /** The feature switches have answered. Until then the mode control is held, not shown as for a member. */
  known: boolean;
}

/** C27: what this person may run as a Task here. Zero requests unless the harness is on, the account is an administrator and a project is open. */
export function useTaskAccess(projectId: string | null): TaskAccess {
  const session = useContext(SessionContext);
  const isAdmin = session?.user.role === 'admin';
  const flag = useFeature('codeHarness');
  const [state, setState] = useState<{ projectId: string | null; canUseCode: boolean; repositories: string[] }>({ projectId: null, canUseCode: false, repositories: [] });
  useEffect(() => {
    setState({ projectId, canUseCode: false, repositories: [] });
    if (!flag.on || !isAdmin || !projectId) return;
    let live = true;
    fetchCode(projectId)
      .then((code) => { if (live) setState({ projectId, canUseCode: true, repositories: (code.repositories ?? []).map((r) => r.id) }); })
      .catch(() => { if (live) setState({ projectId, canUseCode: false, repositories: [] }); });
    return () => { live = false; };
  }, [flag.on, isAdmin, projectId]);
  const current = state.projectId === projectId;
  return { harnessEnabled: flag.on, canUseCode: current && state.canUseCode, repositories: current ? state.repositories : [], offered: flag.on && isAdmin, known: flag.known };
}
