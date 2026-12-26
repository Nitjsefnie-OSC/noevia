import { useCallback, useContext, useEffect, useMemo, useRef, useState, useSyncExternalStore, useLayoutEffect, type MouseEvent } from 'react';
import { useActiveTasks } from '../data/active-tasks';
import { useCodeAccess, useCodeTasksFeed } from '../data/code-tasks';
import { useWaitingFeed } from '../data/waiting';
import { useEngineStats } from '../data/engine-status';
import { ListChecks, Settings } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { useIsMobile, useIsTablet } from '../lib/use-mobile';
import { useKeyboardOpen, useLittleRoom } from '../lib/use-keyboard-open';
import { usePref } from '../lib/persist';
import { TooltipProvider } from '../components/ui/tooltip';
import { ToastViewport } from '../components/ui/toast';
import { Rail, SURFACE_META, type RailPlace } from './Rail';
import { CommandPalette } from './CommandPalette';
import { PhoneMenu, PhoneSettingsLinks } from './PhoneMenu';
import { PageLead, SurfaceLayout } from './SurfaceLayout';
import { FEATURES_CHANGED } from '../../shared/features/api';
import { usePhoneMenu } from './use-phone-menu';
import { railModeOf, type RailMode } from './rail-mode';
import { hashCommand, renamedHash, requestArchivedList, entryNotice, setEntryNotice, subscribeEntryNotice } from '../lib/entry-routes';
import { go, hashIsUnknownSurface, useSubroute, useSurface, type Surface, HeldHash, parseHash, useBeneathHash, redirectModelsHash } from './routes';
import { resolveSurface, surfaceVisible } from '../lib/unfinished-model';
import { useNavFacts } from './nav-facts';
import { useAgentsAvailable, useAgentsProbeError, useAgentsProbeSettled } from '../data/agents-availability';
import { AgentsOff, AgentsUnreachable, CodeRouteOff, CodeUnreachable } from '../surfaces/AgentsOff';
import { useAiProbeSettled } from '../data/ai-availability';
import { useAreas } from '../data/areas';
import { ShellContext, type ShellState } from './shell-context';
import { Later, lazyNamed } from './lazy';
import { DEFAULT_APPEARANCE, DEFAULT_THEME, useTheme } from './theme';
import { SessionContext } from '../data/session';
import { importAccountAppearance } from '../lib/appearance-import';
import { DEFAULT_LAYOUT, clearUiPrefs, useLayout } from './layout';
import { HiddenByColors } from './SafeColors';
import { useMods } from './mods';
import { ChatSurface } from '../surfaces/Chat';
const EngineDrawer = lazyNamed(() => import('../surfaces/EngineDrawer'), 'EngineDrawer');
import { MODE_LABEL, useAgentLabel, useStartMode } from './ModeSwitch';
import { SECOND_MENU_ID, SlimMenu, type MenuEntry } from './SlimMenu';
import { usePageSlide } from './use-page-slide';
import { AGENT_MODE, CLASSIC_MODE, CODE_MODE, DIARY_MODE, modeOfRoute, setModeIntent, useModeIntent, type ModeIntent } from './mode-intent';
import { WorkspaceFrame, WorkspaceHead, useActiveWorkspace, useWorkspaceHealth } from './WorkspaceBar';
import { useFeatureFlagState } from '../../shared/features/useFeatureFlags';
import { NovieHomeContext, TAB_ORDER, keepHome, lastHome, useAskNovieHome, useNovieHome, type Home } from './novie-home';
import { watchOpening } from './novie-opening';
import { useHer } from '../data/novie-mood';
import { NovieSays, NovieSign } from '../components/NovieSign';
import { WORKSPACES, offeredWorkspaces, visibleWorkspaces, workspaceForKey, workspaceHash, type WorkspaceId } from '../data/workspaces';

// Everything but Chat (the page people land on) is fetched the first time it is opened, so the first paint carries the shell and the chat only.
const CodeSurface = lazyNamed(() => import('../surfaces/Code'), 'CodeSurface');
const AgentsSurface = lazyNamed(() => import('../surfaces/Agents'), 'AgentsSurface');
const ProjectsSurface = lazyNamed(() => import('../surfaces/Projects'), 'ProjectsSurface');
const DiarySurface = lazyNamed(() => import('../surfaces/Diary'), 'DiarySurface');
const EngineSurface = lazyNamed(() => import('../surfaces/Engine'), 'EngineSurface');
const SpacesSurface = lazyNamed(() => import('../surfaces/Spaces'), 'SpacesSurface');
const AssistantsSurface = lazyNamed(() => import('../surfaces/Assistants'), 'AssistantsSurface');
const NovieChat = lazyNamed(() => import('../surfaces/NovieChat'), 'NovieChat');
const NovieComputer = lazyNamed(() => import('../surfaces/NovieComputer'), 'NovieComputer');
const MakeSurface = lazyNamed(() => import('../surfaces/Make'), 'MakeSurface');
const SettingsPage = lazyNamed(() => import('./SettingsPage'), 'SettingsPage');
import { useRadioGroupKeys } from '../lib/radio-keys';
const WaitingLine = lazyNamed(() => import('../components/WaitingLine'), 'WaitingLine');
const WaitingSurface = lazyNamed(() => import('../surfaces/Waiting'), 'WaitingSurface');
const DownloadsTray = lazyNamed(() => import('../components/DownloadsTray'), 'DownloadsTray');
import { safeLocal } from '../../shared/safe-storage';
import '../i18n/common';
import '../i18n/shell';
import '../i18n/engine';
import { useT } from '../i18n';
import { surfaceLabel } from '../i18n/labels';
import { openSettingsPage, closeSettingsPage } from './settings-nav';

/** The phone's bottom bar (owner, 22 Dec 2026): the modes this account has, in the order of its home (novie-home.ts), then Settings (Code since 23 Dec, his words: "a dedicated tab at the bottom"). The same in every mode and every preset. Everything else is in a tab's own menu (PhoneMenu) or in Settings. */
const PHONE_TABS = [
  { mode: AGENT_MODE, rail: 'agents', surface: 'agents', label: MODE_LABEL.agent },
  { mode: CLASSIC_MODE, rail: 'chat', surface: 'chat', label: MODE_LABEL.classic },
  { mode: CODE_MODE, rail: 'code', surface: 'code', label: null },
  { mode: DIARY_MODE, rail: 'diary', surface: 'diary', label: null },
] as const;

/** The server gave no answer to whose page this is. It is asked again by itself; the button asks at once. */
function NotLoaded() {
  const t = useT();
  return (
    <SurfaceLayout calm title="Noevia">
      <div role="alert" data-not-loaded="" className="mx-auto flex max-w-md flex-1 flex-col items-center justify-center gap-3 px-6 py-16 text-center">
        <p className="text-sm text-fg-muted">{t('shell.notLoaded')}</p>
        <Button className="pointer-coarse:min-h-touch" onClick={() => window.dispatchEvent(new Event(FEATURES_CHANGED))}>{t('common.tryAgain')}</Button>
      </div>
    </SurfaceLayout>
  );
}

/** Agents opens only where the server says it is on for this account; anywhere else, one plain panel says so (L38-063). Nothing is asked of the server until it has answered. */
function AgentsRoute() {
  const available = useAgentsAvailable();
  const settled = useAgentsProbeSettled();
  const { failed } = useAgentsProbeError();
  // For the one account whose tab is Novie the plain address is her; tasks, channels and the rest stay where they are.
  const novie = useNovieHome();
  const plain = useSubroute() === '';
  if (novie.on && plain) return <NovieChat />;
  // The old page is not drawn first and then taken away again.
  if (!novie.known && plain) return novie.failed ? <NotLoaded /> : null;
  if (available) return <AgentsSurface />;
  // An error is not "off": a 5xx or a gateway error says nothing about the account, so it gets a retry, not the off panel.
  if (failed) return <AgentsUnreachable />;
  return settled ? <AgentsOff /> : null;
}

/** #/code: the tab where this person has Code, else one plain panel that says why not. Nothing before the server has answered. */
function CodeRoute() {
  const access = useCodeAccess();
  if (access === 'checking') return null;
  if (access === 'failed') return <CodeUnreachable />;
  return access === 'allowed' ? <CodeSurface /> : <CodeRouteOff />;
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
    case 'code': return <CodeRoute />;
    case 'waiting': return <WaitingSurface />;
    default: return <ChatSurface />;
  }
}

/** Asks once whether Noevia is Novie's, for everything below. */
export function AppShell() {
  const home = useAskNovieHome();
  return <NovieHomeContext.Provider value={home}><Shell /></NovieHomeContext.Provider>;
}

function Shell() {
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
  useEffect(watchOpening, []);
  const novie = useNovieHome();
  const { failed: agentsFailed } = useAgentsProbeError();
  const userId = sessionUser?.id ?? '';
  const home: Home | null = novie.on ? 'novie' : novie.known && agentsProbed && !agentsFailed ? (canOpenAgent ? 'agents' : 'chat') : null;
  useEffect(() => { if (home) keepHome(userId, home); }, [home, userId]);
  const order = home ?? lastHome(userId);
  /** Her place is kept, empty, until the server has said that she is there. */
  const keepsPlace = order === 'novie' && !novie.on;
  const startMode = useStartMode(userId, canOpenAgent, agentsProbed);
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
  const surface = urlSurface === 'agents' || urlSurface === 'code' ? urlSurface : resolveSurface(urlSurface, facts);
  // While an app is open in the shell nothing in Noevia's own navigation is the current page.
  const navSurface = activeApp ? null : surface;
  const modeIntent = useModeIntent();
  // The top switch: the mode of the page you are on (Agents, Chat, Code or Diary). Engine, Settings, Assistants and the like belong to no mode, so they show the one you were in.
  const routedMode = modeOfRoute(surface, activeApp);
  // An account that cannot open Agents never keeps Agents as its mode, so the switch, the rail and the phone bar agree: on Engine or Settings it shows Chat.
  const canOpenCode = surfaceVisible('code', facts);
  useEffect(() => { if (routedMode && (routedMode !== AGENT_MODE || canOpenAgent) && (routedMode !== CODE_MODE || canOpenCode)) setModeIntent(routedMode); }, [routedMode, canOpenAgent, canOpenCode]);
  // #/code where there is no Code is a panel that says so: no entry is lit for it.
  const routed = routedMode === CODE_MODE && !canOpenCode ? null : routedMode;
  const kept = (modeIntent === AGENT_MODE && !canOpenAgent) || (modeIntent === CODE_MODE && !canOpenCode) ? CLASSIC_MODE : modeIntent;
  const switchMode = routed ?? kept ?? CLASSIC_MODE;
  const switchModes = [
    ...((canOpenAgent || surface === 'agents') && !keepsPlace ? [AGENT_MODE] : []),
    CLASSIC_MODE,
    ...(surfaceVisible('code', facts) ? [CODE_MODE] : []),
    ...(surfaceVisible('diary', facts) || switchMode === DIARY_MODE ? [DIARY_MODE] : []),
  ];
  // One rule for the switch, the rail and the phone bar: the mode above. A page that belongs to no mode (Settings, Engine) keeps the mode you were in, so opening
  // Settings from Agents keeps the Agents rail (L38-008).
  const railMode = railModeOf(switchMode);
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
  // Settings on a computer is a dialog over the page you came from; on a phone it is a tab, a page like the others. Either way the page before it stays mounted and
  // keeps its own address. Which of the two is settled when Settings opens and holds until it closes, so turning the device does not take down a half-filled form.
  const beneath = useBeneathHash();
  const overlaid = surface === 'settings' && !activeApp;
  const settingsTab = useRef(isMobile);
  if (!overlaid) settingsTab.current = isMobile;
  const settingsDialog = overlaid && !settingsTab.current;
  const settingsIsPage = overlaid && !settingsDialog;
  const onSettings = overlaid;
  const onSettingsList = useSubroute() === '';
  const under = parseHash(beneath).surface;
  const pageSurface = !overlaid ? surface : under === 'agents' || under === 'code' ? under : resolveSurface(under, facts);
  // Her page, before it is open: no menu beside it.
  const { at: herAt } = useHer();
  const pageSub = useSubroute();
  /** On the talk with her itself, not on the earlier tasks beside it. */
  const withHer = novie.on && !activeApp && surface === 'agents' && !pageSub;
  const herClosed = novie.on && !activeApp && pageSurface === 'agents' && !(overlaid ? parseHash(beneath).rest[0] : pageSub) && herAt !== 'open' && herAt !== 'unreachable';
  const notice = useSyncExternalStore(subscribeEntryNotice, entryNotice, () => '');
  const keyboardOpen = useKeyboardOpen();
  const littleRoom = useLittleRoom();
  const modsState = useMods();
  const themeState = useTheme(modsState.activeThemeOverrides);
  // B4: the account's saved light / dark / system choice from classic carries over once, on the first v2 load for this account.
  const setThemeChoice = themeState.setTheme;
  useEffect(() => { if (sessionUser) void importAccountAppearance(sessionUser.id, setThemeChoice); }, [sessionUser?.id, setThemeChoice]);
  // Which second menus are out, one answer per entry and kept. The old single answer (the sidebar collapsed or not) is where each starts.
  const [railCollapsed, setRailCollapsed] = usePref('railCollapsed', false);
  const [menus, setMenus] = usePref<Partial<Record<RailMode, boolean>>>('secondMenus', {});
  const [inspectorOpen, setInspectorOpen] = usePref('inspectorOpen', true);
  // Code's list is read while its menu is there: on a computer with the entry, on a phone with the menu or the page.
  useCodeTasksFeed(railMode === 'code');
  useWaitingFeed(navSurface === 'waiting');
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
  const phoneMenuOn = isMobile && !onSettings && !herClosed;
  // Make and Assistants belong to no mode, but on a phone each sits in one tab's menu: that tab is where you are.
  const phoneRail: RailMode = navSurface === 'make' && canOpenAgent && !novie.on ? 'agents' : navSurface === 'assistants' || navSurface === 'make' ? 'chat' : railMode;
  const phoneMenu = usePhoneMenu(phoneMenuOn);
  const showPhoneMenu = phoneMenu.show;
  const [menuAsked, setMenuAsked] = useState(false);
  useEffect(() => { if (menuAsked && phoneMenuOn) { setMenuAsked(false); showPhoneMenu(true); } }, [menuAsked, phoneMenuOn, showPhoneMenu]);
  // Going anywhere, Back included, puts the menu away. Not the command that asked for it (`#/archived`, below), which takes its own address back.
  const phoneMenuOpen = phoneMenu.open;
  useEffect(() => {
    if (!phoneMenuOpen) return undefined;
    const away = (e: HashChangeEvent) => { if (!hashCommand(`#${(e.oldURL || '').split('#')[1] ?? ''}`)) showPhoneMenu(false); };
    window.addEventListener('hashchange', away);
    return () => window.removeEventListener('hashchange', away);
  }, [phoneMenuOpen, showPhoneMenu]);
  const engine = useEngineStats();
  const engineState = !engine ? 'unknown' : engine.up === false ? 'down' : 'up';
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
      setMenus({ ...menus, chat: true }); requestArchivedList(); if (isMobile) setMenuAsked(true);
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
  const visibleApps = visibleWorkspaces(health).filter((w) => w.id !== 'noevia');
  /** An app as a row of the Agents menu, while there is one. */
  const railPlace = (id: WorkspaceId): RailPlace | undefined => {
    const app = visibleApps.find((w) => w.id === id);
    return app && { name: app.name, open: activeApp === id, go: () => pickWorkspace(id) };
  };
  /** The same in the computer's second menu, which goes away while an app is open: the focus must not go with it. */
  const menuPlace = (id: WorkspaceId): RailPlace | undefined => {
    const row = railPlace(id);
    return row && { ...row, go: () => { leaveMenu(); row.go(); } };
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
  const hasMenu = navSurface !== 'make' && !herClosed;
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
    // Her entry leads to her from the earlier tasks too; on the talk it opens and closes her menu, which has no other button on a computer.
    if (entry === AGENT_MODE && novie.on && !withHer) { startMode.choose(entry); return; }
    if (entry === currentEntry && !hasMenu) return;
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
  // What the phone's old More sheet held beside the pages: the account, the models with the engine's light, and the apps that answer. Novie's Place is in the Agents menu.
  const settingsLinks = (
    <PhoneSettingsLinks apps={visibleApps.filter((w) => !canOpenAgent || (w.id !== 'novies-place' && w.id !== 'novie-computer'))} onAccount={() => openSettingsPage('Account')} onEngine={() => setEngineDrawerOpen(true)} onApp={pickWorkspace} />
  );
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
    phoneMenu: phoneMenuOn ? { open: phoneMenuOpen, show: () => showPhoneMenu(true) } : undefined,
  }), [isMobile, isTablet, small, smallInspector, inspectorOpen, setInspectorOpen, layout, layoutState.setLayout, engineDrawerOpen, setEngineDrawerOpen, toggleEngineDrawer, phoneMenuOn, phoneMenuOpen, showPhoneMenu]);

  // Pressed again, a tab opens its menu. Novie's goes to the end of the talk instead: her menu has its button in the bar.
  const pickTab = (mode: ModeIntent, lit: boolean) => {
    const again = lit && routedMode === mode && !activeApp;
    if (again && mode === AGENT_MODE && withHer) { const talk = document.querySelector('main .nt-scroll'); if (talk) talk.scrollTop = talk.scrollHeight; }
    else if (again && !(mode === AGENT_MODE && novie.on)) phoneMenu.show(true);
    else startMode.choose(mode);
  };
  const phoneTabs = TAB_ORDER[order].map((mode) => PHONE_TABS.find((m) => m.mode === mode)!).filter((m) => surfaceVisible(m.surface, facts) || (keepsPlace && m.mode === AGENT_MODE)).map((m) => {
    if (keepsPlace && m.mode === AGENT_MODE) return <span key={m.mode} data-tab-kept="" aria-hidden="true" />;
    const Icon = SURFACE_META[m.surface].icon;
    const lit = !onSettings && phoneRail === m.rail;
    return (
      <button key={m.mode} type="button" data-phone-tab={m.mode} onClick={() => pickTab(m.mode, lit)} aria-current={lit ? 'page' : undefined} className={cn('tab', lit && 'cur')}>
        {novie.on && m.mode === AGENT_MODE ? <NovieSign /> : <Icon className="i" strokeWidth={1.6} />}
        <span>{m.mode === AGENT_MODE ? t(agentLabel) : m.label ? t(m.label) : surfaceLabel(t, m.surface)}</span>
        {novie.on && m.mode === AGENT_MODE && <NovieSays />}
        {m.mode === CODE_MODE && activeTasks.needsYou > 0 && <span className="sr-only">{t('rail.waiting', { count: activeTasks.needsYou })}</span>}
      </button>
    );
  });
  const hers = phoneTabs.findIndex((x) => x.key === AGENT_MODE);
  const settingsTabButton = (
    <button type="button" data-phone-tab="settings" onClick={() => openSettingsPage()} aria-current={onSettings ? 'page' : undefined} className={cn('tab', onSettings && 'cur')}>
      {/* The engine's light, as on the computer's Settings entry. */}
      <span className="tab-lit-icon"><Settings className="i" strokeWidth={1.6} /><span className="tab-light" data-state={engineState} data-engine-light="" aria-hidden="true" /></span>
      <span>{t('common.settings')}</span>
      {engineState !== 'unknown' && <span className="sr-only">{t(engineState === 'down' ? 'rail.engineDown' : 'rail.engineIdle')}</span>}
    </button>
  );

  return (
    <TooltipProvider delayDuration={300} disableHoverableContent>
      <ShellContext.Provider value={shell}>
        {/* The shell is a column on a phone, including a computer showing the phone layout (A5), whatever the window width says. */}
        <div ref={phoneMenu.shell} data-shell={isMobile ? 'phone' : 'desktop'} data-little-room={isMobile && littleRoom ? '' : undefined} className={cn('flex h-dvh-shell w-full flex-col bg-bg text-fg', isMobile && 'phone-shell')}>
          {phoneMenuOn && (
            <PhoneMenu
              panel={phoneMenu.panel}
              mode={phoneRail}
              surface={navSurface}
              open={phoneMenuOpen}
              mounted={phoneMenu.mounted}
              rail={layout.rail}
              agentNav={{ recent: layout.agentRecent }}
              places={{ projects: surfaceVisible('projects', facts), assistants: surfaceVisible('assistants', facts), agents: canOpenAgent, novie: novie.on, place: railPlace('novies-place'), computer: railPlace('novie-computer') }}
              homeHref={homeHref}
              onHome={() => { if (!activeApp) return false; pickWorkspace('noevia'); return true; }}
              onClose={() => showPhoneMenu(false)}
            />
          )}
          <div ref={phoneMenu.page} data-menu-open={!isMobile && menuOpen ? '' : undefined} className={cn('flex min-h-0 w-full flex-1 flex-col print:block', isMobile ? 'phone-page' : 'shell-row md:flex-row')}>
          {/* A phone has its bottom bar and the menu above instead. */}
          {!isMobile && <SlimMenu modes={switchModes} pending={!agentsProbed || keepsPlace} current={currentEntry} onPage={currentEntry === 'make' || currentEntry === 'settings' || routedMode !== null}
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
                place={menuPlace('novies-place')}
                computer={menuPlace('novie-computer')}
              />
            </div>
          )}
          <PageLead.Provider value={isMobile && settingsIsPage && onSettingsList ? settingsLinks : null}>
          <main ref={pageRef} onClick={onPageClick} inert={isMobile && phoneMenuOpen} className="flex min-h-0 min-w-0 flex-1 flex-col">
            <HiddenByColors themeState={themeState} />
            {notice && (
              <div role="status" className="nv-toast flex shrink-0 items-center gap-2 border-b border-border bg-surface px-4 py-2 text-sm text-fg-muted">
                <span className="min-w-0 flex-1">{notice}</span>
                <Button size="sm" variant="ghost" onClick={() => setEntryNotice('')}>{t('common.dismiss')}</Button>
              </div>
            )}
            {/* Above every page but the list itself. */}
            {navSurface !== 'waiting' && <Later fallback={null}><WaitingLine codeListed={navSurface === 'code' && (isMobile ? pageSub === '' : menuOpen)} /></Later>}
            {/* A hidden surface's deep link waits for the Agents probe instead of flashing Chat with that link's sub-route. */}
            {activeApp === 'novie-computer'
              ? (healthSettled && health[activeApp] ? <Later><NovieComputer /></Later> : null)
              : activeApp
              ? (healthSettled && health[activeApp] ? <>{!(isMobile && WORKSPACES.find((w) => w.id === activeApp)!.sandboxed) && <WorkspaceHead workspace={WORKSPACES.find((w) => w.id === activeApp)!} />}<WorkspaceFrame workspace={WORKSPACES.find((w) => w.id === activeApp)!} onKey={onWorkspaceKey} /></> : null)
              : urlSurface === surface || probed ? (
                <>
                  {(overlaid || surface !== 'settings') && (
                    <div key={pageSurface} data-route-surface={pageSurface} hidden={settingsIsPage} className="nv-route-in flex min-h-0 min-w-0 flex-1 flex-col"><Later><HeldHash.Provider value={overlaid ? beneath : null}><SurfaceView surface={pageSurface} /></HeldHash.Provider></Later></div>
                  )}
                  {surface === 'settings' && (
                    <Later fallback={overlaid ? null : undefined}><SettingsPage key="settings" modal={settingsDialog} themeState={themeState} layoutState={layoutState} modsState={modsState} onResetUi={resetUi} /></Later>
                  )}
                </>
              ) : null}
            {/* Last in the column: from md up the tray is docked under the page, which ends above it (ui/corner-panel.tsx). */}
            {/* One tray at a time: the Settings dialog has its own. */}
            {!settingsDialog && <Later fallback={null}><DownloadsTray /></Later>}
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
          </PageLead.Provider>
          {engineDrawerMounted && (
            <Later fallback={null}>
              <EngineDrawer open={engineDrawerOpen} onOpenChange={setEngineDrawerOpen} />
            </Later>
          )}
          {isMobile && !keyboardOpen && (
            // The same bar in every mode and every preset: Diary, Chat, Novie, Code (without her Agents, Chat, Code, Diary), then Settings, under the names of the computer's slim menu. The tab you are on opens
            // its menu. Engine, or an app opened from Settings, belongs to no tab and keeps the one you came from lit (L38 PR 4).
            <nav data-phone-tabs="" aria-label={t('shell.nav.main')} className={cn('tabbar h-tabbar', order === 'novie' && 'tabbar-novie')} inert={phoneMenu.open}>
              {order === 'novie'
                ? <>
                  {/* Her place is the middle one, however long the names beside it are. */}
                  <div className="tab-side">{phoneTabs.slice(0, hers)}</div>
                  {phoneTabs[hers]}
                  <div className="tab-side">{phoneTabs.slice(hers + 1)}{settingsTabButton}</div>
                </>
                : <>{phoneTabs}{settingsTabButton}</>}
            </nav>
          )}
          {/* A finger on the page beside the open menu puts it away; nothing under it is pressed. A keyboard and a screen reader use Close in the menu. */}
          {isMobile && <div ref={phoneMenu.shade} className="phone-shade" data-open={phoneMenu.open ? '' : undefined} aria-hidden="true" onClick={() => phoneMenu.show(false)} />}
          </div>
        </div>

        <CommandPalette />

        <ToastViewport />
      </ShellContext.Provider>
    </TooltipProvider>
  );
}
