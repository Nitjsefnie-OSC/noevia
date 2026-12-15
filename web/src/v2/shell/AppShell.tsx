import { useCallback, useContext, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { useActiveTasks } from '../data/active-tasks';
import { Bot, Cpu, FolderKanban, LayoutGrid, ListChecks, MessageSquare, MoreHorizontal, Search, Settings, Users, Workflow, X } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { useIsMobile, useIsTablet, useIsWide } from '../lib/use-mobile';
import { useKeyboardOpen } from '../lib/use-keyboard-open';
import { usePref } from '../lib/persist';
import { TooltipProvider } from '../components/ui/tooltip';
import { Sheet, SheetClose, SheetContent, SheetDescription, SheetTitle } from '../components/ui/sheet';
import { Drawer, DrawerContent, DrawerDescription, DrawerTitle } from '../components/ui/drawer';
import { ScrollArea } from '../components/ui/scroll-area';
import { AccountRow, RAIL_SEARCH_EVENT, Rail, RailSections, SURFACE_META } from './Rail';
import { hashCommand, renamedHash, requestArchivedList, entryNotice, setEntryNotice, subscribeEntryNotice } from '../lib/entry-routes';
import { go, hashIsUnknownSurface, useSubroute, useSurface, type Surface } from './routes';
import { resolveSurface, surfaceVisible } from '../lib/unfinished-model';
import { useNavFacts } from './nav-facts';
import { useAgentsAvailable, useAgentsProbeError, useAgentsProbeSettled } from '../data/agents-availability';
import { AgentsOff, AgentsUnreachable } from '../surfaces/AgentsOff';
import { useAiProbeSettled } from '../data/ai-availability';
import { useAreas } from '../data/areas';
import { ShellContext, type ShellState } from './shell-context';
import { Later, lazyNamed } from './lazy';
import { DEFAULT_APPEARANCE, DEFAULT_THEME, useTheme } from './theme';
import { SessionContext } from '../data/session';
import { importAccountAppearance } from '../lib/appearance-import';
import { DEFAULT_LAYOUT, clearUiPrefs, useLayout } from './layout';
import { useMods } from './mods';
import { ChatSurface } from '../surfaces/Chat';
import { EngineAnimation } from '../surfaces/EngineAnimation';
import { useDevicesStream } from '../data/engine-devices-stream';
import { useFeature } from '../data/features';
import { ModeSwitch, ModeSwitchPending, useStartMode } from './ModeSwitch';
import { MoreAgentStop } from './AgentStop';
import { AGENT_MODE, CLASSIC_MODE, DIARY_MODE, isAgentView, modeOfRoute, setModeIntent, useModeIntent } from './mode-intent';
import { WorkspaceBar, WorkspaceFrame, useActiveWorkspace, useWorkspaceHealth } from './WorkspaceBar';
import { useFeatureFlagState } from '../../shared/features/useFeatureFlags';
import { WORKSPACES, offeredWorkspaces, visibleWorkspaces, workspaceForKey, workspaceHash, type WorkspaceId } from '../data/workspaces';

// Everything but Chat (the page people land on) is fetched the first time it is opened, so the first paint carries the shell and the chat only.
const AgentsSurface = lazyNamed(() => import('../surfaces/Agents'), 'AgentsSurface');
const ProjectsSurface = lazyNamed(() => import('../surfaces/Projects'), 'ProjectsSurface');
const DiarySurface = lazyNamed(() => import('../surfaces/Diary'), 'DiarySurface');
const EngineSurface = lazyNamed(() => import('../surfaces/Engine'), 'EngineSurface');
const SpacesSurface = lazyNamed(() => import('../surfaces/Spaces'), 'SpacesSurface');
const AssistantsSurface = lazyNamed(() => import('../surfaces/Assistants'), 'AssistantsSurface');
const MakeSurface = lazyNamed(() => import('../surfaces/Make'), 'MakeSurface');
const SettingsPage = lazyNamed(() => import('./SettingsPage'), 'SettingsPage');
import { useRadioGroupKeys } from '../lib/radio-keys';
const ActiveTasksBanner = lazyNamed(() => import('../components/ActiveTasksBanner'), 'ActiveTasksBanner');
const DownloadsTray = lazyNamed(() => import('../components/DownloadsTray'), 'DownloadsTray');
import { safeLocal } from '../../shared/safe-storage';
import '../i18n/common';
import '../i18n/shell';
import '../i18n/engine';
import { useT } from '../i18n';
import { surfaceLabel } from '../i18n/labels';
import { openSettingsPage, closeSettingsPage } from './settings-nav';

// Mobile bottom bar (owner, 2026-11-30): Chat, Agents, Diary and More. Projects lives under More.
const TABS: Surface[] = ['chat', 'agents', 'diary'];
/** Surfaces the phone's More button holds (the tab bar has no room for them). */
const MORE_SURFACES: Surface[] = ['projects', 'engine', 'spaces', 'assistants'];

/** Agents opens only where the server says it is on for this account; anywhere else, one plain panel says so (L38-063). Nothing is asked of the server until it has answered. */
function AgentsRoute() {
  const available = useAgentsAvailable();
  const settled = useAgentsProbeSettled();
  const { failed } = useAgentsProbeError();
  if (available) return <AgentsSurface />;
  // An error is not "off": a 5xx or a gateway error says nothing about the account, so it gets a retry, not the off panel.
  if (failed) return <AgentsUnreachable />;
  return settled ? <AgentsOff /> : null;
}

function SurfaceView({ surface }: { surface: Surface }) {
  switch (surface) {
    case 'agents': return <AgentsRoute />;
    case 'projects': return <ProjectsSurface />;
    case 'diary': return <DiarySurface />;
    case 'engine': return <EngineSurface />;
    case 'ai': return <EngineSurface defaultTab="ai" />;
    case 'spaces': return <SpacesSurface />;
    case 'assistants': return <AssistantsSurface />;
    case 'make': return <MakeSurface />;
    default: return <ChatSurface />;
  }
}

export function AppShell() {
  const t = useT();
  useRadioGroupKeys();
  // Only the apps the server says are configured and open to this person are ever asked about (noevia#3777).
  const { flags: featureFlags, settled: flagsSettled } = useFeatureFlagState();
  const offered = flagsSettled ? offeredWorkspaces(featureFlags) : null;
  const { health, settled: healthSettled } = useWorkspaceHealth(undefined, offered);
  const activeApp = useActiveWorkspace();
  const facts = useNavFacts();
  // A surface with nothing real behind it (deep link, old bookmark, switch turned off) falls back to Chat.
  const sessionUser = useContext(SessionContext)?.user;
  const canOpenAgent = surfaceVisible('agents', facts);
  const agentsProbed = useAgentsProbeSettled();
  const startMode = useStartMode(sessionUser?.id ?? '', canOpenAgent, agentsProbed);
  const routeSurface = useSurface();
  const urlSurface = startMode.landing ? 'agents' : routeSurface;
  // Agents is the one surface a link may open with nothing behind it: it says so (AgentsRoute) instead of falling back to Chat.
  const surface = urlSurface === 'agents' ? 'agents' : resolveSurface(urlSurface, facts);
  // While an app is open in the shell nothing in Noevia's own navigation is the current page.
  const navSurface = activeApp ? null : surface;
  const modeIntent = useModeIntent();
  // The top switch: the mode of the page you are on (Agents, Chat or Diary). Engine, Settings, Assistants and the like belong to no mode, so they show the one you were in.
  const routedMode = modeOfRoute(surface, activeApp);
  // An account that cannot open Agents never keeps Agents as its mode, so the switch, the rail and the phone bar agree: on Engine or Settings it shows Chat.
  useEffect(() => { if (routedMode && (routedMode !== AGENT_MODE || canOpenAgent)) setModeIntent(routedMode); }, [routedMode, canOpenAgent]);
  const switchMode = routedMode ?? (modeIntent === AGENT_MODE && !canOpenAgent ? CLASSIC_MODE : modeIntent) ?? CLASSIC_MODE;
  const switchModes = [
    ...(canOpenAgent || surface === 'agents' ? [AGENT_MODE] : []),
    CLASSIC_MODE,
    ...(surfaceVisible('diary', facts) || switchMode === DIARY_MODE ? [DIARY_MODE] : []),
  ];
  // One rule for the switch, the rail and the phone bar: Agents, an embedded app, or Engine opened as Machines.
  const agentView = canOpenAgent && isAgentView(surface, activeApp, modeIntent);
  const subroute = useSubroute();
  const onAgentsHome = surface === 'agents' && !activeApp;
  const aiProbed = useAiProbeSettled();
  const areasSettled = useAreas().settled;
  // A deep link to a surface the server may not have (Agents, Spaces, Assistants, AI) waits for that surface's probe instead of flashing Chat.
  const probed = urlSurface === 'agents' ? agentsProbed : urlSurface === 'ai' ? aiProbed : urlSurface === 'spaces' || urlSurface === 'assistants' ? areasSettled : true;
  // Keep the address honest too: `#/agents/tasks` would otherwise open Chat with a chat id of "tasks".
  useEffect(() => {
    // An old Assistants address (`#/<old>/<id>`) reads as Chat here, so apply the rename first: the check below would send it to Chat before the listener further down renames it.
    const renamed = renamedHash(window.location.hash);
    if (renamed) { window.location.replace(renamed); return; }
    // A pending start-page choice is not an address: it settles by itself (useStartMode), so it is never rewritten to Chat here.
    if (!startMode.landing && ((urlSurface !== surface && probed) || hashIsUnknownSurface())) {
      if (urlSurface !== surface && probed && (urlSurface === 'spaces' || urlSurface === 'assistants')) setEntryNotice(urlSurface === 'spaces' ? t('shell.notice.spaces') : t('shell.notice.assistants'));
      window.location.replace('#/chat');
    }
  }, [urlSurface, surface, probed, t, startMode.landing]);
  // Pasting an unknown address (#/vault) into an open tab changes the hash without changing the surface.
  useEffect(() => {
    const fix = () => {
      const renamed = renamedHash(window.location.hash); // an old Assistants address keeps its place, under the new name
      if (renamed) window.location.replace(renamed); else if (hashIsUnknownSurface()) window.location.replace('#/chat');
    };
    window.addEventListener('hashchange', fix);
    return () => window.removeEventListener('hashchange', fix);
  }, []);
  const isMobile = useIsMobile();
  const isTablet = useIsTablet();
  const isWide = useIsWide();
  const notice = useSyncExternalStore(subscribeEntryNotice, entryNotice, () => '');
  const keyboardOpen = useKeyboardOpen();
  const modsState = useMods();
  const themeState = useTheme(modsState.activeThemeOverrides);
  // B4: the account's saved light / dark / system choice from classic carries over once, on the first v2 load for this account.
  const setThemeChoice = themeState.setTheme;
  useEffect(() => { if (sessionUser) void importAccountAppearance(sessionUser.id, setThemeChoice); }, [sessionUser?.id, setThemeChoice]);
  const [railCollapsed, setRailCollapsed] = usePref('railCollapsed', false);
  const [inspectorOpen, setInspectorOpen] = usePref('inspectorOpen', true);
  // The live engine panel (owner order 2026-12-09): a side panel where there is room, remembered per person, on by default. It exists only when the server's
  // Engine view is on, and not on the Engine page itself, which draws the same panel beside its own readings.
  const [livePanel, setLivePanel] = usePref('livePanel', true);
  const engineOn = useFeature('engineView').on;
  const roomForPanel = isWide && !isMobile && !isTablet && engineOn;
  const panelShown = roomForPanel && livePanel && surface !== 'engine' && !activeApp;
  const devices = useDevicesStream(panelShown);
  const activeTasks = useActiveTasks();
  const [historyOpen, setHistoryOpen] = useState(false);
  const [moreOpen, setMoreOpen] = useState(false);
  const layoutState = useLayout();
  const { layout } = layoutState;

  // Settings → Layout → Right inspector default: Pinned open / Collapsed override the remembered state.
  useEffect(() => {
    if (layout.inspector === 'pinned') setInspectorOpen(true);
    else if (layout.inspector === 'collapsed') setInspectorOpen(false);
  }, [layout.inspector, setInspectorOpen]);

  // An old link to the archived chats (`#/archived`) is a command, not a place: do it once, then put the address back to chat home so Back and reload do not
  // repeat it. It runs when the shell first appears (after a sign-in) and when such an address is typed into an open tab. (`#/settings/<page>` is a real page.)
  useEffect(() => {
    const run = () => {
      const cmd = hashCommand(window.location.hash);
      if (!cmd) return;
      window.location.replace('#/chat');
      setRailCollapsed(false); requestArchivedList(); if (isMobile) setHistoryOpen(true);
    };
    run();
    window.addEventListener('hashchange', run);
    return () => window.removeEventListener('hashchange', run);
  }, [isMobile, setRailCollapsed]);

  // The Noevia | Hermes | n8n strip at the very top. An app opens inside the shell at `#/workspace/<app>`; Noevia means "back to the page I left".
  const lastNoevia = useRef('#/chat');
  const pickWorkspace = useCallback((id: WorkspaceId) => {
    if (id === 'noevia') { if (activeApp) window.location.hash = lastNoevia.current; return; }
    if (!activeApp) lastNoevia.current = window.location.hash.startsWith('#/') ? window.location.hash : '#/chat';
    window.location.hash = workspaceHash(id);
  }, [activeApp]);
  // An app that does not answer (a deep link, or it stopped while open) has nothing to show: back to chat, with the reason said once.
  useEffect(() => {
    if (!activeApp || !healthSettled || health[activeApp]) return;
    setEntryNotice(t('shell.workspaces.unavailable', { name: WORKSPACES.find((w) => w.id === activeApp)?.name ?? '' }));
    window.location.replace('#/chat');
  }, [activeApp, healthSettled, health, t]);
  // Alt + 1/2/3 opens the first, second or third tab, for the ones that are showing. The same handler is given to the app frame, because a key pressed
  // inside the app never reaches this window. Where Option types a character (a Mac), a text field keeps its own keys.
  const onWorkspaceKey = useCallback((e: KeyboardEvent) => {
    const id = workspaceForKey(e);
    if (!id || !visibleWorkspaces(health).some((w) => w.id === id)) return;
    const target = e.target as HTMLElement | null;
    const editable = !!target && (target.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(target.tagName));
    if (e.isComposing || (editable && /Mac|iPhone|iPad/.test(navigator.platform))) return;
    e.preventDefault();
    pickWorkspace(id);
  }, [health, pickWorkspace]);
  useEffect(() => {
    window.addEventListener('keydown', onWorkspaceKey);
    return () => window.removeEventListener('keydown', onWorkspaceKey);
  }, [onWorkspaceKey]);

  // Global shortcuts (legacy parity): ⌘K search chats, ⌘, settings, ⌘⇧O new chat, ⌘/ or ? keybindings.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing || e.altKey) return;
      if (!e.metaKey && !e.ctrlKey) {
        if (e.key !== '?') return;
        const target = e.target as HTMLElement | null;
        if (target && (target.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(target.tagName))) return;
        e.preventDefault();
        openSettingsPage('Keybindings');
        return;
      }
      const k = e.key.toLowerCase();
      if (k === 'k' && !e.shiftKey) {
        e.preventDefault();
        if (isMobile) setHistoryOpen(true);
        if (railCollapsed) setRailCollapsed(false);
        window.setTimeout(() => window.dispatchEvent(new Event(RAIL_SEARCH_EVENT)), 0);
      } else if (k === ',') {
        e.preventDefault();
        openSettingsPage();
      } else if (k === '/' && !e.shiftKey) {
        e.preventDefault();
        openSettingsPage('Keybindings');
      } else if (k === 'o' && e.shiftKey) {
        e.preventDefault();
        go('chat');
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [isMobile, railCollapsed, setRailCollapsed]);

  /** "Reset UI to default": stock theme, appearance, layout, rail and inspector, live and in storage. */
  const resetUi = () => {
    themeState.setTheme(DEFAULT_THEME);
    themeState.setAppearance(DEFAULT_APPEARANCE);
    layoutState.setLayout(DEFAULT_LAYOUT);
    modsState.clearMods();
    setRailCollapsed(false);
    setInspectorOpen(true);
    clearUiPrefs(safeLocal);
    safeLocal.removeItem('noevia.v2.' + startMode.key);
  };

  // Tablet keeps the rail collapsed; the inspector closes by default on small screens.
  // On a tablet the rail starts collapsed, and its own toggle can still expand it for that visit.
  const [tabletRailOpen, setTabletRailOpen] = useState(false);
  const collapsed = isTablet ? !tabletRailOpen : railCollapsed;
  // Small screens open the inspector as a sheet on demand, so it never starts open there.
  const [smallInspector, setSmallInspector] = useState(false);
  const small = isMobile || isTablet;

  const shell: ShellState = useMemo(() => ({
    isMobile,
    isTablet,
    inspectorOpen: small ? smallInspector : inspectorOpen,
    setInspectorOpen: (open) => (small ? setSmallInspector(open) : setInspectorOpen(open)),
    openHistory: () => setHistoryOpen(true),
    openSettings: (category) => openSettingsPage(category),
    closeSettings: () => closeSettingsPage(),
    layout,
    setLayout: layoutState.setLayout,
  }), [isMobile, isTablet, small, smallInspector, inspectorOpen, setInspectorOpen, layout, layoutState.setLayout]);

  return (
    <TooltipProvider delayDuration={300} disableHoverableContent>
      <ShellContext.Provider value={shell}>
        {/* The shell is a column on a phone, including a computer showing the phone layout (A5), whatever the window width says. */}
        <div className="flex h-dvh-shell w-full flex-col bg-bg text-fg">
          <div className="mode-container print:hidden">
            <WorkspaceBar
              health={health}
              active={activeApp ?? 'noevia'}
              onPick={pickWorkspace}
              isMobile={isMobile}
              modeSwitch={!agentsProbed ? <ModeSwitchPending /> : switchModes.length > 1 ? <ModeSwitch mode={switchMode} modes={switchModes} choose={startMode.choose} onModePage={routedMode !== null} /> : null}
            />
          </div>
          <div className={cn('flex min-h-0 w-full flex-1 flex-col print:block', isMobile ? '' : 'md:flex-row')}>
          {!isMobile && (
            <Rail
              surface={navSurface}
              collapsed={collapsed}
              rail={layout.rail}
              onToggle={() => (isTablet ? setTabletRailOpen(!tabletRailOpen) : setRailCollapsed(!railCollapsed))}
              onSettings={() => openSettingsPage()}
              livePanel={roomForPanel ? { open: livePanel, onToggle: () => setLivePanel(!livePanel) } : undefined}
              agentNav={agentView ? { health, active: activeApp, onPick: pickWorkspace, items: layout.agentRail, recent: layout.agentRecent } : undefined}
            />
          )}
          <main className="flex min-h-0 min-w-0 flex-1 flex-col">
            {layout.preset === 'simple' && !isMobile && (
              <nav data-simple-bar="desktop" aria-label={t('shell.simple.navAria')} className="flex shrink-0 items-center justify-center gap-1 border-b border-border bg-surface px-4 py-1.5">
                <button type="button" data-simple-tab="chat" onClick={() => go('chat')} aria-current={navSurface === 'chat' ? 'page' : undefined}
                  className={cn('inline-flex min-h-9 items-center gap-1.5 rounded-full px-3 text-sm transition-colors duration-instant focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand', navSurface === 'chat' ? 'bg-selected font-medium text-fg' : 'text-fg-muted hover:bg-hover hover:text-fg')}>
                  <MessageSquare className="size-4" strokeWidth={1.75} aria-hidden />
                  {t('shell.nav.chat')}
                </button>
                {surfaceVisible('agents', facts) && (
                  <button type="button" data-simple-tab="tasks" onClick={() => go('agents', 'tasks')} aria-current={navSurface === 'agents' ? 'page' : undefined}
                    className={cn('inline-flex min-h-9 items-center gap-1.5 rounded-full px-3 text-sm transition-colors duration-instant focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand', navSurface === 'agents' ? 'bg-selected font-medium text-fg' : 'text-fg-muted hover:bg-hover hover:text-fg')}>
                    <ListChecks className="size-4" strokeWidth={1.75} aria-hidden />
                    {t('rail.agent.tasks')}
                  </button>
                )}
                <button type="button" data-simple-tab="make" onClick={() => go('make')} aria-current={navSurface === 'make' ? 'page' : undefined}
                  className={cn('inline-flex min-h-9 items-center gap-1.5 rounded-full px-3 text-sm transition-colors duration-instant focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand', navSurface === 'make' ? 'bg-selected font-medium text-fg' : 'text-fg-muted hover:bg-hover hover:text-fg')}>
                  <LayoutGrid className="size-4" strokeWidth={1.75} aria-hidden />
                  {t('shell.make.title')}
                </button>
              </nav>
            )}
            {notice && (
              <div role="status" className="flex shrink-0 items-center gap-2 border-b border-border bg-surface px-4 py-2 text-sm text-fg-muted">
                <span className="min-w-0 flex-1">{notice}</span>
                <Button size="sm" variant="ghost" onClick={() => setEntryNotice('')}>{t('common.dismiss')}</Button>
              </div>
            )}
            {/* The Agents page lists a task that needs you itself; the banner would only say it twice. */}
            {!onAgentsHome && <Later fallback={null}><ActiveTasksBanner /></Later>}
            {/* A hidden surface's deep link waits for the Agents probe instead of flashing Chat with that link's sub-route. */}
            {activeApp
              ? (healthSettled && health[activeApp] ? <WorkspaceFrame workspace={WORKSPACES.find((w) => w.id === activeApp)!} onKey={onWorkspaceKey} /> : null)
              : urlSurface === surface || probed ? <Later>{surface === 'settings' ? <SettingsPage key="settings" themeState={themeState} layoutState={layoutState} modsState={modsState} onResetUi={resetUi} /> : <SurfaceView key={surface} surface={surface} />}</Later> : null}
            {/* Last in the column: from md up the tray is docked under the page, which ends above it (ui/corner-panel.tsx). */}
            <Later fallback={null}><DownloadsTray /></Later>
            {layout.preset === 'pro' && (
              <div
                role="status"
                data-pro-status-bar=""
                aria-label={t('shell.pro.statusAria')}
                className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-t border-border bg-surface px-3 py-1.5 text-xs text-fg-muted print:hidden"
              >
                <div className="flex flex-wrap items-center gap-3">
                  <button
                    type="button"
                    data-pro-status-layout=""
                    onClick={() => openSettingsPage('Layout')}
                    className="inline-flex items-center gap-1.5 rounded-md px-1.5 py-0.5 font-medium text-fg transition-colors duration-instant hover:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand"
                  >
                    <span className="size-1.5 rounded-full bg-brand" aria-hidden />
                    {t('shell.pro.badge')}
                  </button>
                  {/* A plain link, not a health claim: the live pane and Engine > Live show the real state. */}
                  {engineOn && (
                  <button
                    type="button"
                    data-pro-status-engine=""
                    onClick={() => go('engine', 'live')}
                    className="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-fg-muted transition-colors duration-instant hover:bg-hover hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand"
                  >
                    <Cpu className="size-3.5" strokeWidth={1.75} aria-hidden />
                    {t('shell.pro.engine')}
                  </button>
                  )}
                  {surfaceVisible('agents', facts) && (
                    <button
                      type="button"
                      data-pro-status-tasks=""
                      onClick={() => go('agents', 'tasks')}
                      className="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-fg-muted transition-colors duration-instant hover:bg-hover hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand"
                    >
                      <ListChecks className="size-3.5" strokeWidth={1.75} aria-hidden />
                      {t('shell.pro.tasks', { count: String(activeTasks.total) })}
                    </button>
                  )}
                </div>
                {roomForPanel && (
                  <button
                    type="button"
                    data-pro-status-pane=""
                    aria-pressed={livePanel}
                    onClick={() => setLivePanel(!livePanel)}
                    className="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-fg-muted transition-colors duration-instant hover:bg-hover hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand"
                  >
                    {livePanel ? t('shell.pro.hidePane') : t('shell.pro.showPane')}
                  </button>
                )}
              </div>
            )}
          </main>
          {panelShown && devices.available !== false && (
            <aside data-live-panel aria-label={t('engine.anim.title')} className="flex w-72 shrink-0 flex-col gap-3 overflow-y-auto border-l border-border bg-surface p-4 print:hidden">
              <EngineAnimation available={devices.available} reading={devices.reading} live={devices.live} />
            </aside>
          )}
          {isMobile && !keyboardOpen && (
            <nav data-simple-bar={layout.preset === 'simple' ? 'mobile' : undefined} aria-label={t('shell.nav.main')} className="tabbar h-tabbar">
              {layout.preset === 'simple' ? (
                <>
                  <button type="button" data-simple-tab="chat" onClick={() => go('chat')} aria-current={navSurface === 'chat' ? 'page' : undefined}
                    className={cn('tab', navSurface === 'chat' && 'cur')}>
                    <MessageSquare className="i" strokeWidth={1.6} />
                    <span>{t('shell.nav.chat')}</span>
                  </button>
                  {surfaceVisible('agents', facts) && (
                    <button type="button" data-simple-tab="tasks" onClick={() => go('agents', 'tasks')} aria-current={navSurface === 'agents' ? 'page' : undefined}
                      className={cn('tab', navSurface === 'agents' && 'cur')}>
                      <ListChecks className="i" strokeWidth={1.6} />
                      <span>{t('rail.agent.tasks')}</span>
                    </button>
                  )}
                  <button type="button" data-simple-tab="make" onClick={() => go('make')} aria-current={navSurface === 'make' ? 'page' : undefined}
                    className={cn('tab', navSurface === 'make' && 'cur')}>
                    <LayoutGrid className="i" strokeWidth={1.6} />
                    <span>{t('shell.make.title')}</span>
                  </button>
                </>
              ) : agentView && (
                <>
                  <button type="button" data-agent-tab="tasks" onClick={() => go('agents', 'tasks')} aria-current={onAgentsHome && subroute === 'tasks' ? 'page' : undefined}
                    className={cn('tab', onAgentsHome && subroute === 'tasks' && 'cur')}>
                    <ListChecks className="i" strokeWidth={1.6} />
                    <span>{t('rail.agent.tasks')}</span>
                    {activeTasks.needsYou > 0 && <span className="tbadge" aria-hidden="true">{activeTasks.needsYou}</span>}
                  </button>
                  {health.n8n && (
                    <button type="button" data-agent-tab="workflows" onClick={() => go('agents', 'workflows')} aria-current={onAgentsHome && subroute === 'workflows' ? 'page' : undefined}
                      className={cn('tab', onAgentsHome && subroute === 'workflows' && 'cur')}>
                      <Workflow className="i" strokeWidth={1.6} />
                      <span>{t('rail.agent.workflows')}</span>
                    </button>
                  )}
                  {health.hermes && (
                    <button type="button" data-agent-tab="hermes" onClick={() => pickWorkspace('hermes')} aria-current={activeApp === 'hermes' ? 'page' : undefined}
                      className={cn('tab', activeApp === 'hermes' && 'cur')}>
                      <Bot className="i" strokeWidth={1.6} />
                      <span>{WORKSPACES.find((w) => w.id === 'hermes')?.name}</span>
                    </button>
                  )}
                </>
              )}
              {layout.preset !== 'simple' && !agentView && TABS.filter((s) => surfaceVisible(s, facts)).map((s) => {
                const Icon = SURFACE_META[s].icon;
                return (
                  <button
                    key={s}
                    type="button"
                    onClick={() => go(s)}
                    aria-current={navSurface === s ? 'page' : undefined}
                    className={cn('tab', navSurface === s && 'cur')}
                  >
                    <Icon className="i" strokeWidth={1.6} />
                    <span>{surfaceLabel(t, s)}</span>
                  </button>
                );
              })}
              <button
                type="button"
                onClick={() => setMoreOpen(true)}
                aria-current={navSurface && MORE_SURFACES.includes(navSurface) ? 'page' : undefined}
                className={cn('tab', navSurface && MORE_SURFACES.includes(navSurface) && 'cur')}
              >
                <MoreHorizontal className="i" strokeWidth={1.6} />
                <span>{t('shell.nav.more')}</span>
              </button>
            </nav>
          )}
          </div>
        </div>

        {isMobile && (
          <>
            <Sheet open={historyOpen} onOpenChange={setHistoryOpen}>
              <SheetContent side="left" close={false}>
                {/* #357: the rail header's Search button does not exist on a phone, so the drawer carries its own. It asks the chat list below
                    (the same filter field Ctrl/Cmd+K opens) to show and focus its field. L31: title, Search and Close share one bar row, centred on one line. */}
                <div className="history-head">
                  <SheetTitle className="min-w-0 flex-1 truncate p-0 text-base font-semibold">{t('shell.openHistory')}</SheetTitle>
                  <button type="button" className="icon-btn min-h-touch min-w-touch" aria-label={t('rail.searchChats')} data-rail-search onClick={() => window.dispatchEvent(new Event(RAIL_SEARCH_EVENT))}><Search className="i" strokeWidth={1.75} /></button>
                  <SheetClose className="icon-btn" aria-label={t('common.close')}><X className="i" strokeWidth={1.75} /></SheetClose>
                </div>
                <SheetDescription>{t('shell.sheetDescription')}</SheetDescription>
                <ScrollArea className="flex-1 px-2">
                  {/* Chat, Agents, Diary and More live in the bottom bar, so the sidebar keeps only chats and projects. */}
                  <RailSections surface={navSurface} collapsed={false} rail={layout.rail.filter((e) => e.id !== 'surfaces')} onNavigate={() => setHistoryOpen(false)} />
                </ScrollArea>
                <div className="border-t border-border p-3"><AccountRow collapsed={false} gear onSettings={() => { setHistoryOpen(false); openSettingsPage(); }} /></div>
              </SheetContent>
            </Sheet>
            <Drawer open={moreOpen} onOpenChange={setMoreOpen}>
              <DrawerContent>
                <DrawerTitle className="more-title">{t('shell.nav.more')}</DrawerTitle>
                <DrawerDescription>{t('shell.moreDescription')}</DrawerDescription>
                {/* L31: an inset grouped list (iOS settings style): one 16 px left edge for the title, the group labels and every row. */}
                <div className="more-sheet" data-more-sheet="">
                  {/* In Agent mode the bottom bar holds the agent places, so Chat and Diary are one tap away here. */}
                  {agentView && (
                    <div className="more-group">
                      {TABS.filter((s) => s !== 'agents' && surfaceVisible(s, facts)).map((s) => {
                        const Icon = SURFACE_META[s].icon;
                        return (
                          <button key={s} type="button" data-more-page={s} className="more-row" onClick={() => { go(s); setMoreOpen(false); }}>
                            <Icon className="i" strokeWidth={1.75} /> {surfaceLabel(t, s)}
                          </button>
                        );
                      })}
                    </div>
                  )}
                  <div className="more-label">{t('shell.more.workspace')}</div>
                  <div className="more-group">
                    {surfaceVisible('projects', facts) && (
                      <button type="button" className="more-row" onClick={() => { go('projects'); setMoreOpen(false); }}>
                        <FolderKanban className="i" strokeWidth={1.75} /> {surfaceLabel(t, 'projects')}
                      </button>
                    )}
                    {surfaceVisible('assistants', facts) && (
                      <button type="button" className="more-row" onClick={() => { go('assistants'); setMoreOpen(false); }}>
                        <Users className="i" strokeWidth={1.75} /> {surfaceLabel(t, 'assistants')}
                      </button>
                    )}
                    {/* Agent mode on a phone: the global Stop (or Resume after it), as in the rail; read only while this sheet is open. */}
                    {agentView && <MoreAgentStop />}
                  </div>
                  <div className="more-label">{t('shell.more.app')}</div>
                  <div className="more-group">
                    <button type="button" className="more-row" data-more-engine onClick={() => { setModeIntent(agentView ? AGENT_MODE : CLASSIC_MODE); go('engine'); setMoreOpen(false); }}>
                      {/* From Agent mode this is Machines and keeps Agent mode, as in the rail. */}
                      <Cpu className="i" strokeWidth={1.75} /> {surfaceLabel(t, 'engine')}
                    </button>
                    <button type="button" className="more-row" onClick={() => { setMoreOpen(false); openSettingsPage(); }}>
                      <Settings className="i" strokeWidth={1.75} /> {t('common.settings')}
                    </button>
                  </div>
                  <div className="more-group more-account"><AccountRow collapsed={false} onSettings={() => { setMoreOpen(false); openSettingsPage(); }} /></div>
                </div>
              </DrawerContent>
            </Drawer>
          </>
        )}

      </ShellContext.Provider>
    </TooltipProvider>
  );
}
