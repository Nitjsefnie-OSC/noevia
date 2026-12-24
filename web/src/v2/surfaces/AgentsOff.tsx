import { formatClock } from '../i18n/format';
import { Bot, Code2, TriangleAlert, Workflow } from 'lucide-react';
import { SurfaceLayout } from '../shell/SurfaceLayout';
import { useNavFacts } from '../shell/nav-facts';
import { useAgentsProbeError } from '../data/agents-availability';
import { refreshCodeTasks } from '../data/code-tasks';
import { go } from '../shell/routes';
import { openSettingsPage } from '../shell/settings-nav';
import { Button } from '../components/ui/button';
import { useT } from '../i18n';
import '../i18n/agents';
import '../i18n/common';
import '../i18n/projects';
import '../i18n/shell';

/** Agents is shown only when the server confirms it is on for this account (L38-063). A link or bookmark to it from an account where it is off lands here:
 *  one plain panel, never the empty or sample screens the page used to fall back to. */
export function AgentsOff() {
  const t = useT();
  const { isAdmin } = useNavFacts();
  return (
    <SurfaceLayout title={t('agents.title')}>
      <div role="status" data-agents-off="" className="mx-auto flex max-w-md flex-1 flex-col items-center justify-center gap-3 px-6 py-16 text-center">
        <Bot className="size-8 text-fg-subtle" strokeWidth={1.5} aria-hidden />
        <h2 className="text-lg font-semibold text-fg">{t('agents.off.title')}</h2>
        {!isAdmin && <p className="text-sm text-fg-muted">{t('agents.off.body')}</p>}
        {isAdmin && <p className="text-sm text-fg-muted" data-agents-off-admin="">{t('agents.off.admin')}</p>}
        <div className="mt-2 flex flex-wrap justify-center gap-2">
          <Button onClick={() => go('chat')}>{t('agents.off.chat')}</Button>
        </div>
      </div>
    </SurfaceLayout>
  );
}

/** The Agents check failed (a server or gateway error, no answer): Agents may be on, so this says so and offers another try, instead of "isn't switched on". */
export function AgentsUnreachable() {
  const t = useT();
  const { retry, checking, failures, failedAt } = useAgentsProbeError();
  // A second failure in a row says so, with the time, so a Retry that changed nothing still answers.
  const again = failures > 1 && failedAt !== null;
  return (
    <SurfaceLayout title={t('agents.title')}>
      <div role="alert" data-agents-unreachable="" className="mx-auto flex max-w-md flex-1 flex-col items-center justify-center gap-3 px-6 py-16 text-center">
        <TriangleAlert className="size-8 text-fg-subtle" strokeWidth={1.5} aria-hidden />
        <p className="text-sm text-fg-muted" data-agents-unreachable-text="">
          {again ? t('agents.unreachable.still', { time: formatClock(new Date(failedAt), t.locale) }) : t('agents.unreachable.title')}
        </p>
        <Button onClick={retry} disabled={checking}>{checking ? t('agents.unreachable.trying') : t('common.tryAgain')}</Button>
      </div>
    </SurfaceLayout>
  );
}

/** #4036: #/code explains itself instead of silently redirecting to #/chat. */
export function CodeRouteOff() {
  const t = useT();
  const { isAdmin } = useNavFacts();
  return (
    <SurfaceLayout title={t('shell.nav.code')}>
      <div role="status" data-code-off="" className="mx-auto flex max-w-md flex-1 flex-col items-center justify-center gap-3 px-6 py-16 text-center">
        <Code2 className="size-8 text-fg-subtle" strokeWidth={1.5} aria-hidden />
        <h2 className="text-lg font-semibold text-fg">{t(isAdmin ? 'agents.codeOff.adminTitle' : 'agents.codeOff.title')}</h2>
        <p className="text-sm text-fg-muted">{t(isAdmin ? 'agents.codeOff.adminBody' : 'agents.codeOff.body')}</p>
        <div className="mt-2 flex flex-wrap justify-center gap-2">
          {isAdmin && <Button variant="outline" onClick={() => openSettingsPage('Assistant')}>{t('common.settings')}</Button>}
          <Button onClick={() => go('chat')}>{t('agents.off.chat')}</Button>
        </div>
      </div>
    </SurfaceLayout>
  );
}

/** A member whose list gave no answer: Code may be there, so this says so. It is asked again by itself, and at once with the button. */
export function CodeUnreachable() {
  const t = useT();
  return (
    <SurfaceLayout title={t('shell.nav.code')}>
      <div role="alert" data-code-unreachable="" className="mx-auto flex max-w-md flex-1 flex-col items-center justify-center gap-3 px-6 py-16 text-center">
        <TriangleAlert className="size-8 text-fg-subtle" strokeWidth={1.5} aria-hidden />
        <p className="text-sm text-fg-muted">{t('projects.task.readFailed')}</p>
        <Button onClick={() => void refreshCodeTasks()}>{t('common.tryAgain')}</Button>
      </div>
    </SurfaceLayout>
  );
}

/** #4036: #/workflows explains itself instead of silently redirecting to #/chat (native workflows UI is separate). */
export function WorkflowsRouteOff() {
  const t = useT();
  const { isAdmin, agentsAvailable } = useNavFacts();
  return (
    <SurfaceLayout title={t('shell.nav.workflows')}>
      <div role="status" data-workflows-off="" className="mx-auto flex max-w-md flex-1 flex-col items-center justify-center gap-3 px-6 py-16 text-center">
        <Workflow className="size-8 text-fg-subtle" strokeWidth={1.5} aria-hidden />
        <h2 className="text-lg font-semibold text-fg">{t(isAdmin ? 'agents.workflowsOff.adminTitle' : 'agents.workflowsOff.title')}</h2>
        <p className="text-sm text-fg-muted">{t(isAdmin ? 'agents.workflowsOff.adminBody' : 'agents.workflowsOff.body')}</p>
        <div className="mt-2 flex flex-wrap justify-center gap-2">
          {agentsAvailable && <Button variant="outline" onClick={() => go('agents')}>{t('agents.workflowsOff.agents')}</Button>}
          <Button onClick={() => go('chat')}>{t('agents.off.chat')}</Button>
        </div>
      </div>
    </SurfaceLayout>
  );
}
