import type { ReactNode, RefObject } from 'react';
import { Bot, FolderKanban, LayoutGrid, Monitor, Search, Users, Waves, Workflow } from 'lucide-react';
import { NoeviaMark } from '../components/NoeviaMark';
import { cn } from '../lib/utils';
import { useEngineStats } from '../data/engine-status';
import { useSession } from '../data/session';
import type { Workspace, WorkspaceId } from '../data/workspaces';
import { useT } from '../i18n';
import { surfaceLabel } from '../i18n/labels';
import { openPalette } from './CommandPalette';
import type { RailEntry } from './layout-model';
import { AGENTS_MAKE_LABEL, MODE_LABEL, useAgentLabel } from './ModeSwitch';
import { AgentStopSection, RailList, RailPrimary, RailRow, RailSearch, type AgentNav, type RailPlace } from './Rail';
import type { RailMode } from './rail-mode';
import { go, type Surface } from './routes';
import '../i18n/common';
import '../i18n/engine';
import '../i18n/shell';
import './phone-menu.css';

/** What the menu may offer this person beyond the tab's own list. */
export interface PhonePlaces {
  projects: boolean;
  assistants: boolean;
  /** Noevia is Novie's: that menu holds only what is hers, and Make sits in Chat's. */
  novie: boolean;
  /** Whether there is an Agents tab: without one, Make sits in Chat's menu, and Novie's Place and her computer in Settings. */
  agents: boolean;
  /** Novie's Place, while it answers. */
  place?: RailPlace;
  /** Her computer, for the one account that has it. */
  computer?: RailPlace;
}

/**
 * The phone's menu for the tab you are in, under the page (use-phone-menu.ts moves both). Its content is the computer's second menu for the same entry (Rail.tsx),
 * plus what a phone has nowhere else: Assistants, Make, Novie's Place and Stop all agents.
 */
export function PhoneMenu({ panel, mode, surface, open, mounted, rail, agentNav, places, homeHref, onHome, onClose }: {
  panel: RefObject<HTMLDivElement | null>; mode: RailMode; surface: Surface | null; open: boolean; mounted: boolean;
  rail: RailEntry[]; agentNav: AgentNav; places: PhonePlaces; homeHref: string;
  /** A plain tap on the logo: true when it was dealt with here (an open app goes back to the page before it). */
  onHome: () => boolean; onClose: () => void;
}) {
  const t = useT();
  const agentLabel = useAgentLabel();
  const title = mode === 'diary' || mode === 'code' ? surfaceLabel(t, mode) : t(mode === 'agents' ? agentLabel : MODE_LABEL.classic);
  const to = (s: Surface) => { go(s); onClose(); };
  const make = <RailRow icon={LayoutGrid} label={t(AGENTS_MAKE_LABEL)} collapsed={false} active={surface === 'make'} onClick={() => to('make')} />;
  const extra: ReactNode = mode === 'agents' ? (
    <>
      {places.place && <RailRow icon={Waves} label={places.place.name} collapsed={false} active={places.place.open} onClick={() => { places.place?.go(); onClose(); }} />}
      {places.computer && <RailRow icon={Monitor} label={places.computer.name} collapsed={false} active={places.computer.open} onClick={() => { places.computer?.go(); onClose(); }} />}
      {!places.novie && make}
    </>
  ) : mode === 'chat' ? (
    <>
      {/* The Projects section has its own way in; hidden in Settings > Layout, the page still has one here. */}
      {places.projects && !rail.some((r) => r.id === 'projects' && r.visible) && <RailRow icon={FolderKanban} label={surfaceLabel(t, 'projects')} collapsed={false} active={surface === 'projects'} onClick={() => to('projects')} />}
      {places.assistants && <RailRow icon={Users} label={surfaceLabel(t, 'assistants')} collapsed={false} active={surface === 'assistants'} onClick={() => to('assistants')} />}
      {(!places.agents || places.novie) && make}
    </>
  ) : null;
  return (
    <div ref={panel} className="phone-menu" data-phone-menu={mode} tabIndex={-1} inert={!open} role={open ? 'dialog' : undefined} aria-modal={open || undefined} aria-label={t('shell.menu.name', { name: title })}>
      <div className="phone-menu-head">
        {/* With Novie home is her talk, the first row below. */}
        {!(places.novie && mode === 'agents') && (
          // The logo is a real link home (#3984), so a long press can open it in a new tab.
        <a href={homeHref} className="icon-btn" data-brand-home="" aria-label={t('shell.nav.homeLink')}
          onClick={(e) => { if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button !== 0) return; if (onHome()) e.preventDefault(); onClose(); }}>
          <NoeviaMark className="i" />
        </a>
        )}
        <h2 className={places.novie && mode === 'agents' ? 'ps-3' : undefined}>{title}</h2>
        {mode !== 'chat' && (
          <button type="button" className="icon-btn" data-rail-search="" aria-label={t('rail.searchChats')} onClick={() => { onClose(); openPalette(); }}><Search className="i" strokeWidth={1.75} /></button>
        )}
      </div>
      {mounted && (
        <>
          <div className="phone-menu-top">
            {mode === 'chat' && <RailSearch onOpen={onClose} />}
            <RailPrimary mode={mode} collapsed={false} onNavigate={onClose} />
          </div>
          <div className="phone-menu-scroll">
            <RailList mode={mode} surface={surface} collapsed={false} rail={rail} agentNav={agentNav} onNavigate={onClose} sheet extra={extra} />
          </div>
          {mode === 'agents' && <AgentStopSection collapsed={false} />}
        </>
      )}
      {/* For a screen reader and a keyboard: the page beside the menu, which a finger taps, is out of their reach while the menu is open. */}
      <button type="button" className="phone-menu-close" data-menu-close="" onClick={onClose}>{t('shell.menu.close')}</button>
    </div>
  );
}

/** At the top of the phone's Settings: who you are, the models with the engine's light, and the apps that are running. */
export function PhoneSettingsLinks({ apps, onAccount, onEngine, onApp }: {
  apps: readonly Workspace[]; onAccount: () => void; onEngine: () => void; onApp: (id: WorkspaceId) => void;
}) {
  const t = useT();
  const { user } = useSession();
  const stats = useEngineStats();
  const name = user.displayName || user.username;
  const state = !stats ? null : stats.up === false ? 'down' : 'up';
  return (
    <nav aria-label={t('shell.nav.main')} className="phone-links snav" data-phone-settings-links="">
      <div className="snav-group">
        <button type="button" data-phone-link="account" onClick={onAccount} aria-label={t('rail.account', { name })}>
          <span aria-hidden className="avatar">{name.slice(0, 1).toUpperCase()}</span>
          <span className="phone-link-text"><span>{name}</span><small>{user.role === 'admin' ? t('rail.userAdmin', { username: user.username }) : user.username}</small></span>
        </button>
        <button type="button" data-phone-link="engine" onClick={onEngine}>
          <span aria-hidden className="phone-link-mark"><span data-engine-light="" className={cn('dot', state && (state === 'down' ? 'err' : 'ok'))} /></span>
          <span className="phone-link-text"><span>{surfaceLabel(t, 'engine')}</span>{state && <small className={state === 'up' ? 'sr-only' : undefined}>{t(state === 'down' ? 'rail.engineDown' : 'rail.engineIdle')}</small>}</span>
        </button>
        {apps.map((w) => {
          const Icon = w.id === 'hermes' ? Bot : w.id === 'novies-place' ? Waves : w.id === 'novie-computer' ? Monitor : Workflow;
          return (
            <button key={w.id} type="button" data-phone-link={w.id} onClick={() => onApp(w.id)}>
              <span aria-hidden className="phone-link-mark"><Icon className="i" strokeWidth={1.75} /></span>
              <span className="phone-link-text"><span>{w.name}</span></span>
            </button>
          );
        })}
      </div>
    </nav>
  );
}
