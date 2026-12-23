import { useCallback, useContext, useEffect, useMemo, useRef, useState, useSyncExternalStore, useLayoutEffect, type MouseEvent } from 'react';
import { useActiveTasks } from '../data/active-tasks';
import { Bot, Cpu, ExternalLink, FolderKanban, LayoutGrid, ListChecks, Monitor, MoreHorizontal, Search, Settings, Users, Waves, Workflow, X } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { useIsMobile, useIsTablet } from '../lib/use-mobile';
import { useKeyboardOpen } from '../lib/use-keyboard-open';
import { usePref } from '../lib/persist';
import { TooltipProvider } from '../components/ui/tooltip';
import { Drawer, DrawerClose, DrawerContent, DrawerDescription, DrawerTitle } from '../components/ui/drawer';
import { ToastViewport } from '../components/ui/toast';
import { ProfileButton, Rail, RailList, RailPrimary, SURFACE_META, type RailPlace } from './Rail';
import { CommandPalette, openPalette } from './CommandPalette';
import { railModeOf, type RailMode } from './rail-mode';
import { hashCommand, renamedHash, requestArchivedList, entryNotice, setEntryNotice, subscribeEntryNotice } from '../lib/entry-routes';
import { NoeviaMark } from '../components/NoeviaMark';
import { go, hashIsUnknownSurface, useSubroute, useSurface, type Surface, HeldHash, parseHash, useBeneathHash, redirectModelsHash } from './routes';
import { resolveSurface, surfaceVisible } from '../lib/unfinished-model';
import { useNavFacts } from './nav-facts';
import { useAgentsAvailable, useAgentsProbeError, useAgentsProbeSettled } from '../data/agents-availability';
import { AgentsOff, AgentsUnreachable, CodeRouteOff, WorkflowsRouteOff } from '../surfaces/AgentsOff';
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
const EngineDrawer = lazyNamed(() => import('../surfaces/EngineDrawer'), 'EngineDrawer');
import { MODE_LABEL, useAgentLabel, useStartMode } from './ModeSwitch';
import { SECOND_MENU_ID, SlimMenu, type MenuEntry } from './SlimMenu';
import { usePageSlide } from './use-page-slide';
import { AGENT_MODE, CLASSIC_MODE, DIARY_MODE, modeOfRoute, setModeIntent, useModeIntent } from './mode-intent';
import { WorkspaceFrame, WorkspaceHead, useActiveWorkspace, useWorkspaceHealth } from './WorkspaceBar';
import { useFeatureFlagState } from '../../shared/features/useFeatureFlags';
import { useFeature } from '../data/features';
import { WORKSPACES, offeredWorkspaces, visibleWorkspaces, workspaceForKey, workspaceHash, type WorkspaceId } from '../data/workspaces';

// Everything but Chat (the page people land on) is fetched the first time it is opened, so the first paint carries the shell and the chat only.
const AgentsSurface = lazyNamed(() => import('../surfaces/Agents'), 'AgentsSurface');
const ProjectsSurface = lazyNamed(() => import('../surfaces/Projects'), 'ProjectsSurface');
const DiarySurface = lazyNamed(() => import('../surfaces/Diary'), 'DiarySurface');
const EngineSurface = lazyNamed(() => import('../surfaces/Engine'), 'EngineSurface');
const SpacesSurface = lazyNamed(() => import('../surfaces/Spaces'), 'SpacesSurface');
const AssistantsSurface = lazyNamed(() => import('../surfaces/Assistants'), 'AssistantsSurface');
const NovieChat = lazyNamed(() => import('../surfaces/NovieChat'), 'NovieChat');
const NovieComputer = lazyNamed(() => import('../surfaces/NovieComputer'), 'NovieComputer');
const MakeSurface = lazyNamed(() => import('../surfaces/Make'), 'MakeSurface');
const NativeWorkflowsPage = lazyNamed(() => import('../surfaces/NativeWorkflows'), 'NativeWorkflowsPage');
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
/** The phone's bottom bar, in the order of the desktop switch: the three modes, then More. The same in every mode and every preset (L38 PR 4). */
const PHONE_TABS = [
  { mode: AGENT_MODE, rail: 'agents', surface: 'agents', label: MODE_LABEL.agent },
  { mode: CLASSIC_MODE, rail: 'chat', surface: 'chat', label: MODE_LABEL.classic },
  { mode: DIARY_MODE, rail: 'diary', surface: 'diary', label: null },
] as const;
/** Surfaces the phone's More button holds (the tab bar has no room for them). */

/** Agents opens only where the server says it is on for this account; anywhere else, one plain panel says so (L38-063). Nothing is asked of the server until it has answered. */
function AgentsRoute() {
  const available = useAgentsAvailable();
  const settled = useAgentsProbeSettled();
  const { failed } = useAgentsProbeError();
  // For the one account whose tab is Novie the plain address is her; tasks, channels and the rest stay where they are.
  const novie = useFeature('novieTab').on;
  const plain = useSubroute() === '';
  if (novie && plain) return <NovieChat />;
  if (available) return <AgentsSurface />;
  // An error is not "off": a 5xx or a gateway error says nothing about the account, so it gets a retry, not the off panel.
  if (failed) return <AgentsUnreachable />;
  return settled ? <AgentsOff /> : null;
}

/** #/workflows: Noevia's own workflows where the server offers them (it says so only to administrators), else why not. */
export function WorkflowsRoute() {
  const { flags, settled } = useFeatureFlagState();
  // Not from the cached paint: the page asks for the workflows as soon as it mounts.
  if (!settled) return null;
  return flags.nativeWorkflows === true ? <NativeWorkflowsPage /> : <WorkflowsRouteOff />;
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
    case 'code': return <CodeRouteOff />;
    case 'workflows': return <WorkflowsRoute />;
    default: return <ChatSurface />;
  }
}

export function AppShell() {
  const t = useT();
  const agentLabel = useAgentLabel();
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
  // A wide screen has no Engine or AI page: those addresses open the Models page of the Settings dialog.
  useState(() => redirectModelsHash());
  useLayoutEffect(() => {
    redirectModelsHash();
    window.addEventListener('hashchange', redirectModelsHash, true);
    return () => window.removeEventListener('hashchange', redirectModelsHash, true);
  }, []);
  const routeSurface = useSurface();
  const urlSurface = startMode.landing ? 'agents' : routeSurface;
  // Agents is the one surface a link may open with nothing behind it: it says so (AgentsRoute) instead of falling back to Chat.
  const surface = urlSurface === 'agents' || urlSurface === 'code' || urlSurface === 'workflows' ? urlSurface : resolveSurface(urlSurface, facts);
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
  // One rule for the switch, the rail and the phone bar: the mode above. A page that belongs to no mode (Settings, Engine) keeps the mode you were in, so opening
  // Settings from Agents keeps the Agents rail (L38-008).
  const railMode = railModeOf(switchMode);
  // On a phone there is no sidebar: More holds the mode's list, and says so to a screen reader.
  const modeListHint = t(railMode === 'agents' ? 'shell.sheetDescriptionAgents' : railMode === 'diary' ? 'shell.sheetDescriptionDiary' : 'shell.sheetDescription');
  const onAgentsHome = surface === 'agents' && !activeApp;
  const homeHref = !agentsProbed || canOpenAgent ? '#/agents' : '#/chat';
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
  // Settings is a dialog over the page you came from, which stays mounted and keeps its own address. A phone draws the same dialog as a sheet
  // (tokens.css), so turning the device takes down neither the page under it nor the form in front.
  const beneath = useBeneathHash();
  const overlaid = surface === 'settings' && !activeApp;
  const under = parseHash(beneath).surface;
  const pageSurface = !overlaid ? surface : under === 'agents' || under === 'code' || under === 'workflows' ? under : resolveSurface(under, facts);
  const notice = useSyncExternalStore(subscribeEntryNotice, entryNotice, () => '');
  const keyboardOpen = useKeyboardOpen();
  const modsState = useMods();
  const themeState = useTheme(modsState.activeThemeOverrides);
  // B4: the account's saved light / dark / system choice from classic carries over once, on the first v2 load for this account.
  const setThemeChoice = themeState.setTheme;
  useEffect(() => { if (sessionUser) void importAccountAppearance(sessionUser.id, setThemeChoice); }, [sessionUser?.id, setThemeChoice]);
  // Which second menus are out, one answer per entry and kept. The old single answer (the sidebar collapsed or not) is where each starts.
  const [railCollapsed, setRailCollapsed] = usePref('railCollapsed', false);
  const [menus, setMenus] = usePref<Partial<Record<RailMode, boolean>>>('secondMenus', {});
  const [inspectorOpen, setInspectorOpen] = usePref('inspectorOpen', true);
  // Right-side Engine drawer (bottom sheet on phone), opened from the Settings window or by ⌘⇧E on a computer, from the light in the page's bar on a phone.
  const [engineDrawerOpen, setEngineDrawerOpenState] = useState(false);
  const [engineDrawerMounted, setEngineDrawerMounted] = useState(false);
  const setEngineDrawerOpen = useCallback((next: boolean) => {
    if (next) setEngineDrawerMounted(true);
    setEngineDrawerOpenState(next);
  }, []);
  const toggleEngineDrawer = useCallback(() => {
    setEngineDrawerMounted(true);
    setEngineDrawerOpenState((v) => !v);
  }, []);
  const activeTasks = useActiveTasks();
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
      setMenus({ ...menus, chat: true }); requestArchivedList(); if (isMobile) setMoreOpen(true);
    };
    run();
    window.addEventListener('hashchange', run);
    return () => window.removeEventListener('hashchange', run);
  }, [isMobile, menus, setMenus]);

  // The apps beside Noevia: Hermes and Novie's Place (n8n remains fallback when Novie's Place is off). An app opens inside the shell at `#/workspace/<app>`; Noevia means "back to the page I left".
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
  /** An app as a row of the Agents menu, while there is one. */
  const railPlace = (id: WorkspaceId): RailPlace | undefined => {
    const app = visibleWorkspaces(health).find((w) => w.id === id);
    return app && { name: app.name, open: activeApp === id, go: () => { leaveMenu(); pickWorkspace(id); } };
  };
  // Alt + 1/2/3/4 opens the first, second, third or fourth tab, for the ones that are showing. The same handler is given to the app frame, because a key pressed
  // inside the app never reaches this window. Where Option types a character (a Mac), a text field keeps its own keys.
  const onWorkspaceKey = useCallback((e: KeyboardEvent) => {
    const id = workspaceForKey(e, health);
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

  // Global shortcuts (legacy parity): ⌘K search chats, ⌘, settings, ⌘⇧O new chat, ⌘/ or ? keybindings, ⌘⇧E the engine.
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
      // ⌘K is the command palette's own (CommandPalette.tsx): the same box in every mode.
      if (k === ',') {
        e.preventDefault();
        openSettingsPage();
      } else if (k === '/' && !e.shiftKey) {
        e.preventDefault();
        openSettingsPage('Keybindings');
      } else if (k === 'e' && e.shiftKey) {
        e.preventDefault();
        toggleEngineDrawer();
      } else if (k === 'o' && e.shiftKey) {
        e.preventDefault();
        go('chat');
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [toggleEngineDrawer]);

  /** "Reset UI to default": stock theme, appearance, layout, rail and inspector, live and in storage. */
  const resetUi = () => {
    themeState.setTheme(DEFAULT_THEME);
    themeState.setAppearance(DEFAULT_APPEARANCE);
    layoutState.setLayout(DEFAULT_LAYOUT);
    modsState.clearMods();
    setMenus({});
    setRailCollapsed(false);
    setInspectorOpen(true);
    clearUiPrefs(safeLocal);
    safeLocal.removeItem('noevia.v2.' + startMode.key);
  };

  // An app open in the shell (Hermes, Novie's Place, or fallback n8n) starts with the second menu away, for its full width; leaving it brings the remembered state
  // back. On a tablet the second menu starts away too. Make has no second menu: everything it offers is on its page.
  const [tabletRailOpen, setTabletRailOpen] = useState(false);
  const [workspaceRailOpen, setWorkspaceRailOpen] = useState(false);
  useEffect(() => { setWorkspaceRailOpen(false); }, [activeApp]);
  const hasMenu = navSurface !== 'make';
  const menuOpen = hasMenu && (activeApp ? workspaceRailOpen : isTablet ? tabletRailOpen : menus[railMode] ?? !railCollapsed);
  const showMenu = (open: boolean) => {
    if (activeApp) setWorkspaceRailOpen(open); else if (isTablet) setTabletRailOpen(open); else setMenus({ ...menus, [railMode]: open });
  };
  const pageRef = useRef<HTMLElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  usePageSlide(pageRef, menuRef, !isMobile && menuOpen);
  const currentEntry: MenuEntry = surface === 'settings' && !activeApp ? 'settings' : navSurface === 'make' ? 'make' : switchMode;
  const pickEntry = (entry: MenuEntry) => {
    if (entry === 'settings') { openSettingsPage(); return; }
    if (entry === 'make') { go('make'); return; }
    if (entry === currentEntry && !activeApp) { showMenu(!menuOpen); return; }
    if (entry === currentEntry && !workspaceRailOpen) { showMenu(true); return; }
    startMode.choose(entry);
  };
  // Closing from inside the second menu would leave the focus on something no longer there: it goes to the menu's own entry.
  const leaveMenu = () => {
    if (menuRef.current?.contains(document.activeElement)) document.querySelector<HTMLElement>('[data-slim-menu] [aria-expanded]')?.focus();
  };
  const closeMenu = () => {
    leaveMenu();
    showMenu(false);
  };
  // A click on the page itself puts the second menu away. Not one on something that does its own job, nor on words: they are there to be selected, and the
  // first click of a double click would already move them away.
  const onPageClick = (e: MouseEvent<HTMLElement>) => {
    const target = e.target as Element;
    if (!menuOpen || isMobile || e.defaultPrevented || !e.currentTarget.contains(target) || !!window.getSelection()?.toString()) return;
    if (target.closest('a, button, input, textarea, select, label, summary, form, iframe, [contenteditable], [role="button"], [role="separator"], [role="grid"], [tabindex="0"], .composer, .msg-a, .msg-u')) return;
    if ([...target.childNodes].some((n) => n.nodeType === Node.TEXT_NODE && n.nodeValue?.trim())) return;
    closeMenu();
  };
  // Small screens open the inspector as a sheet on demand, so it never starts open there.
  const [smallInspector, setSmallInspector] = useState(false);
  const small = isMobile || isTablet;

  const shell: ShellState = useMemo(() => ({
    isMobile,
    isTablet,
    inspectorOpen: small ? smallInspector : inspectorOpen,
    setInspectorOpen: (open) => (small ? setSmallInspector(open) : setInspectorOpen(open)),
    openSettings: (category) => openSettingsPage(category),
    closeSettings: () => closeSettingsPage(),
    layout,
    setLayout: layoutState.setLayout,
    engineDrawerOpen,
    setEngineDrawerOpen,
    toggleEngineDrawer,
  }), [isMobile, isTablet, small, smallInspector, inspectorOpen, setInspectorOpen, layout, layoutState.setLayout, engineDrawerOpen, setEngineDrawerOpen, toggleEngineDrawer]);

  return (
    <TooltipProvider delayDuration={300} disableHoverableContent>
      <ShellContext.Provider value={shell}>
        {/* The shell is a column on a phone, including a computer showing the phone layout (A5), whatever the window width says. */}
        <div data-shell={isMobile ? 'phone' : 'desktop'} className="flex h-dvh-shell w-full flex-col bg-bg text-fg">
          <div data-menu-open={!isMobile && menuOpen ? '' : undefined} className={cn('flex min-h-0 w-full flex-1 flex-col print:block', isMobile ? '' : 'shell-row md:flex-row')}>
          {/* On a phone the bottom bar is the one mode control and the apps live in More (L38 PR 4), so neither menu is drawn. */}
          {!isMobile && <SlimMenu modes={switchModes} pending={!agentsProbed} current={currentEntry} onPage={currentEntry === 'make' || currentEntry === 'settings' || routedMode !== null}
            menuOpen={hasMenu && currentEntry !== 'settings' ? menuOpen : undefined} needsYou={activeTasks.needsYou} onPick={pickEntry} />}
          {!isMobile && hasMenu && (
            <div ref={menuRef} id={SECOND_MENU_ID} className="second-menu print:hidden" data-open={menuOpen ? '' : undefined} inert={!menuOpen}>
              <Rail
                surface={navSurface}
                mode={railMode}
                rail={layout.rail}
                onClose={closeMenu}
                onSettings={() => openSettingsPage()}
                agentNav={{ recent: layout.agentRecent }}
                place={railPlace('novies-place')}
                computer={railPlace('novie-computer')}
              />
            </div>
          )}
          <main ref={pageRef} onClick={onPageClick} className="flex min-h-0 min-w-0 flex-1 flex-col">
            {notice && (
              <div role="status" className="nv-toast flex shrink-0 items-center gap-2 border-b border-border bg-surface px-4 py-2 text-sm text-fg-muted">
                <span className="min-w-0 flex-1">{notice}</span>
                <Button size="sm" variant="ghost" onClick={() => setEntryNotice('')}>{t('common.dismiss')}</Button>
              </div>
            )}
            {/* The Agents page lists a task that needs you itself; the banner would only say it twice. */}
            {!onAgentsHome && <Later fallback={null}><ActiveTasksBanner /></Later>}
            {/* A hidden surface's deep link waits for the Agents probe instead of flashing Chat with that link's sub-route. */}
            {activeApp === 'novie-computer'
              ? (healthSettled && health[activeApp] ? <Later><NovieComputer /></Later> : null)
              : activeApp
              ? (healthSettled && health[activeApp] ? <>{!isMobile && <WorkspaceHead workspace={WORKSPACES.find((w) => w.id === activeApp)!} />}<WorkspaceFrame workspace={WORKSPACES.find((w) => w.id === activeApp)!} onKey={onWorkspaceKey} /></> : null)
              : urlSurface === surface || probed ? (
                <>
                  {(overlaid || surface !== 'settings') && (
                    <div key={pageSurface} data-route-surface={pageSurface} className="nv-route-in flex min-h-0 min-w-0 flex-1 flex-col"><Later><HeldHash.Provider value={overlaid ? beneath : null}><SurfaceView surface={pageSurface} /></HeldHash.Provider></Later></div>
                  )}
                  {surface === 'settings' && (
                    <Later fallback={overlaid ? null : undefined}><SettingsPage key="settings" modal={overlaid} themeState={themeState} layoutState={layoutState} modsState={modsState} onResetUi={resetUi} /></Later>
                  )}
                </>
              ) : null}
            {/* Last in the column: from md up the tray is docked under the page, which ends above it (ui/corner-panel.tsx). */}
            {/* One tray at a time: the Settings dialog has its own. */}
            {!(overlaid && surface === 'settings') && <Later fallback={null}><DownloadsTray /></Later>}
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
                  {/* Engine has one entry, the light at the top right of the page, so this bar does not repeat it. */}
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
              </div>
            )}
          </main>
          {engineDrawerMounted && (
            <Later fallback={null}>
              <EngineDrawer open={engineDrawerOpen} onOpenChange={setEngineDrawerOpen} />
            </Later>
          )}
          {isMobile && !keyboardOpen && (
            // The same bar in every mode and every preset: Agents, Chat, Diary, then More, in the order of the desktop switch and under the same names.
            // The tab that is lit is the mode you are in, so Settings, Engine or an app opened from Agents keep Agents lit (L38 PR 4).
            <nav data-phone-tabs="" aria-label={t('shell.nav.main')} className="tabbar h-tabbar">
              {PHONE_TABS.filter((m) => surfaceVisible(m.surface, facts)).map((m) => {
                const Icon = SURFACE_META[m.surface].icon;
                const lit = railMode === m.rail;
                return (
                  <button key={m.mode} type="button" data-phone-tab={m.mode} onClick={() => startMode.choose(m.mode)} aria-current={lit ? 'page' : undefined} className={cn('tab', lit && 'cur')}>
                    <Icon className="i" strokeWidth={1.6} />
                    <span>{m.mode === AGENT_MODE ? t(agentLabel) : m.label ? t(m.label) : surfaceLabel(t, 'diary')}</span>
                    {m.mode === AGENT_MODE && activeTasks.needsYou > 0 && <span className="tbadge" aria-hidden="true">{activeTasks.needsYou}</span>}
                  </button>
                );
              })}
              <button
                type="button"
                data-phone-tab="more"
                onClick={() => setMoreOpen(true)}
                className="tab"
              >
                <MoreHorizontal className="i" strokeWidth={1.6} />
                <span>{t('shell.nav.more')}</span>
              </button>
            </nav>
          )}
          </div>
        </div>

        <CommandPalette />

        {isMobile && (
          <Drawer open={moreOpen} onOpenChange={setMoreOpen}>
            <DrawerContent>
              {/* The phone's one menu (there is no sidebar): pages and apps as tiles, then this mode's list, with the account pinned below. */}
              <div className="more-head">
                <DrawerTitle className="more-title">{t('shell.nav.more')}</DrawerTitle>
                <button type="button" className="icon-btn min-h-touch min-w-touch" aria-label={t('rail.searchChats')} data-rail-search onClick={() => { setMoreOpen(false); openPalette(); }}><Search className="i" strokeWidth={1.75} /></button>
                <DrawerClose className="icon-btn min-h-touch min-w-touch" aria-label={t('common.close')}><X className="i" strokeWidth={1.75} /></DrawerClose>
              </div>
              <DrawerDescription>{t('shell.moreDescription')}. {modeListHint}</DrawerDescription>
              <div className="more-sheet" data-more-sheet="">
                <div className="more-scroll">
                  <div className="more-tiles">
                  {/* The workspace row (Noevia | Hermes | Novie's Place) lives here on a phone, where the top of the screen has no room for it (E-9). */}
                  {visibleWorkspaces(health).length > 0 && (
                    <>
                      <div className="contents" data-more-workspaces="">
                        {visibleWorkspaces(health).map((w) => (w.id === 'noevia' ? (
                          // The logo is a real link home (#3984): on a phone it lives here, with the apps. A plain tap from an open app comes back to Noevia; modified clicks open home natively.
                          <a key={w.id} href={homeHref} data-more-workspace={w.id} data-workspace={w.id} data-brand-home="" aria-label={t('shell.nav.homeLink')} aria-current={activeApp ? undefined : 'page'} className="more-row more-tile"
                            onClick={(e) => {
                              if (!(e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button !== 0)) { if (activeApp) { e.preventDefault(); pickWorkspace('noevia'); } setMoreOpen(false); }
                            }}>
                            <NoeviaMark className="i workspace-mark" /> <span>{w.name}</span>
                          </a>
                        ) : (
                          <button key={w.id} type="button" data-more-workspace={w.id} aria-current={(activeApp ?? 'noevia') === w.id ? 'page' : undefined} className="more-row more-tile"
                            onClick={() => { pickWorkspace(w.id); setMoreOpen(false); }}>
                            {w.id === 'hermes' ? <Bot className="i" strokeWidth={1.75} /> : w.id === 'novies-place' ? <Waves className="i" strokeWidth={1.75} /> : w.id === 'novie-computer' ? <Monitor className="i" strokeWidth={1.75} /> : <Workflow className="i" strokeWidth={1.75} />} <span>{w.name}</span>
                          </button>
                        )))}
                      </div>
                    </>
                  )}
                  {surfaceVisible('projects', facts) && (
                    <button type="button" className="more-row more-tile" data-more-page="projects" aria-current={navSurface === 'projects' ? 'page' : undefined} onClick={() => { go('projects'); setMoreOpen(false); }}>
                      <FolderKanban className="i" strokeWidth={1.75} /> <span>{surfaceLabel(t, 'projects')}</span>
                    </button>
                  )}
                  {surfaceVisible('assistants', facts) && (
                    <button type="button" className="more-row more-tile" data-more-page="assistants" aria-current={navSurface === 'assistants' ? 'page' : undefined} onClick={() => { go('assistants'); setMoreOpen(false); }}>
                      <Users className="i" strokeWidth={1.75} /> <span>{surfaceLabel(t, 'assistants')}</span>
                    </button>
                  )}
                  <button type="button" className="more-row more-tile" data-more-page="make" aria-current={navSurface === 'make' ? 'page' : undefined} onClick={() => { go('make'); setMoreOpen(false); }}>
                    <LayoutGrid className="i" strokeWidth={1.75} /> <span>{t('shell.make.title')}</span>
                  </button>
                  <button type="button" className="more-row more-tile" data-more-engine aria-current={navSurface === 'engine' ? 'page' : undefined} onClick={() => { setMoreOpen(false); setEngineDrawerOpen(true); }}>
                    <Cpu className="i" strokeWidth={1.75} /> <span>{surfaceLabel(t, 'engine')}</span>
                  </button>
                  {/* The sheet's description promises settings, so it has a tile of its own, not only the profile menu below. */}
                  <button type="button" className="more-row more-tile" data-more-page="settings" aria-current={navSurface === 'settings' ? 'page' : undefined} onClick={() => { setMoreOpen(false); openSettingsPage(); }}>
                    <Settings className="i" strokeWidth={1.75} /> <span>{t('common.settings')}</span>
                  </button>
                  </div>
                  {/* The header's "Open in a new tab" link is not drawn on a phone, so an open app keeps it here, under the app tiles. */}
                  {activeApp && activeApp !== 'novie-computer' && (
                    <div className="more-group more-newtab">
                      <a data-more-new-tab="" href={WORKSPACES.find((w) => w.id === activeApp)?.path} target="_blank" rel="noopener" className="more-row" onClick={() => setMoreOpen(false)}>
                        <ExternalLink className="i" strokeWidth={1.75} /> {t('shell.workspaces.newTab')}
                      </a>
                    </div>
                  )}
                  {/* The same list as the desktop sidebar: the mode's primary action and its list. Make is already a tile, and Stop all agents comes first, where it is seen without scrolling. */}
                  <div className="more-mode" data-more-mode={railMode}>
                    <RailPrimary mode={railMode} collapsed={false} onNavigate={() => setMoreOpen(false)} />
                    <RailList mode={railMode} surface={navSurface} collapsed={false} rail={layout.rail} agentNav={{ recent: layout.agentRecent }} onNavigate={() => setMoreOpen(false)} sheet />
                  </div>
                </div>
                <div className="more-foot"><ProfileButton collapsed={false} onSettings={() => { setMoreOpen(false); openSettingsPage(); }} /></div>
              </div>
            </DrawerContent>
          </Drawer>
        )}

        <ToastViewport />
      </ShellContext.Provider>
    </TooltipProvider>
  );
}
