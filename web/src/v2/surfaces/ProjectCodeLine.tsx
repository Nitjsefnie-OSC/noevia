import { useEffect, useState } from 'react';
import { fetchCode } from '../../shared/code/api';
import { useCodeAccess } from '../data/code-tasks';
import { goPath } from '../shell/routes';
import '../i18n/projects';
import { useT } from '../i18n';

/** On a project's page: how many code tasks it has, and the way to them in Code. Nothing while there are none, or where this person has no Code. */
export function ProjectCodeLine({ projectId }: { projectId: string }) {
  const t = useT();
  const allowed = useCodeAccess() === 'allowed';
  const [count, setCount] = useState({ projectId: '', n: 0 });
  useEffect(() => {
    if (!allowed) return undefined;
    let live = true;
    fetchCode(projectId).then((c) => { if (live) setCount({ projectId, n: c.tasks.length }); }, () => undefined);
    return () => { live = false; };
  }, [allowed, projectId]);
  if (!allowed || count.projectId !== projectId || count.n === 0) return null;
  return <button type="button" data-project-code="" className="mt-1 rounded-sm py-1 text-sm text-fg-subtle underline underline-offset-4 hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring phone:min-h-touch" onClick={() => goPath('code', projectId)}>{t.plural('projects.home.codeTasks', count.n)}</button>;
}
