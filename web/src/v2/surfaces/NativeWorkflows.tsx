import { useEffect } from 'react';

/** The page that was here is gone. The shell still names it (AppShell.tsx), so whoever gets this far is taken to Agents; old addresses never do (`goneHash` in shell/routes.ts). */
export function NativeWorkflowsPage() {
  useEffect(() => { window.location.replace('#/agents'); }, []);
  return null;
}
