import type { ReactNode } from 'react';
import { fetchResearch } from '../../shared/research-api';
import { fetchBrowser } from '../../shared/browser-api';
import type { Project } from '../../shared/types';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '../components/ui/tabs';
import { Column } from '../shell/SurfaceLayout';
import { goPath, useHashParts } from '../shell/routes';
import { useProjectGate, type GateAccess } from '../data/project-gate';
import { Later, lazyNamed } from '../shell/lazy';
import '../i18n/projects';
import { useT, type Translate } from '../i18n';

// Each of these tabs is fetched when its tab is first opened.
const ResearchTab = lazyNamed(() => import('./ProjectResearch'), 'ResearchTab');
const BrowserTab = lazyNamed(() => import('./ProjectBrowser'), 'BrowserTab');

export type ProjectTab = 'overview' | 'research' | 'browser';

/** The tabs a project shows. Overview is always there. Research and Browser appear only once their own access check has said yes
 *  (feature switch on, the server answered); Code is a place of its own (surfaces/Code.tsx). A tab the address asks for before that is held on Overview, then opens. */
export function useProjectTabs(project: Project, t: Translate): { tabs: { id: ProjectTab; label: string }[]; active: ProjectTab; panel: (id: ProjectTab) => ReactNode } {
  const research = useProjectGate('deepResearch', project.id, fetchResearch);
  const browser = useProjectGate('browserExecutor', project.id, fetchBrowser);
  const parts = useHashParts();
  const requested = parts[1] as ProjectTab | undefined;
  const allowed: Record<Exclude<ProjectTab, 'overview'>, GateAccess> = { research: research.access, browser: browser.access };
  const tabs: { id: ProjectTab; label: string }[] = [{ id: 'overview', label: t('projects.tabs.overview') }];
  if (allowed.research === 'allowed') tabs.push({ id: 'research', label: t('projects.tabs.research') });
  if (allowed.browser === 'allowed') tabs.push({ id: 'browser', label: t('projects.tabs.browser') });
  const active = tabs.some((x) => x.id === requested) ? (requested as ProjectTab) : 'overview';
  const panel = (id: ProjectTab): ReactNode => {
    if (id === 'research' && research.data) return <Later><ResearchTab key={project.id} project={project} initial={research.data} /></Later>;
    if (id === 'browser' && browser.data) return <Later><BrowserTab key={project.id} project={project} initial={browser.data} /></Later>;
    return null;
  };
  return { tabs, active, panel };
}

/** The project page with its tabs. With no gated tab on offer it is the plain overview, exactly as before. */
export function ProjectTabsHost({ project, overview }: { project: Project; overview: ReactNode }) {
  const t = useT();
  const { tabs, active, panel } = useProjectTabs(project, t);
  if (tabs.length === 1) return <>{overview}</>;
  return (
    <Tabs value={active} onValueChange={(v) => goPath('projects', project.id, v === 'overview' ? '' : v)} className="gap-0">
      <Column width="page" className="min-w-0 pt-6">
        <TabsList aria-label={t('projects.tabs.sections')} className="max-w-full overflow-x-auto">
          {tabs.map((tab) => <TabsTrigger key={tab.id} value={tab.id}>{tab.label}</TabsTrigger>)}
        </TabsList>
      </Column>
      <TabsContent value="overview" className="min-w-0">{overview}</TabsContent>
      {tabs.filter((tab) => tab.id !== 'overview').map((tab) => (
        <TabsContent key={tab.id} value={tab.id} className="min-w-0">
          <Column width="page" className="py-6">{panel(tab.id)}</Column>
        </TabsContent>
      ))}
    </Tabs>
  );
}
