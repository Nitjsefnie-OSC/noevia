import { useEffect, useRef, useState } from 'react';
import { readPref, writePref } from '../lib/persist';
import { parseHash } from './routes';
import { modeOfRoute, setModeIntent, type ModeIntent } from './mode-intent';
import { useNovieHome, lastHome } from './novie-home';
import '../i18n/shell';

type Mode = ModeIntent;

/** The mode names, for places that label a mode outside the switch (the menus and the phone's tabs). */
export const MODE_LABEL = { agent: 'shell.mode.agent', classic: 'shell.mode.classic' } as const;
/** Agents is called Novie for the one account whose tab is her (`novieTab`, said by the server; never from this browser's remembered switches). */
export function useAgentLabel(): typeof MODE_LABEL.agent | 'shell.mode.novie' {
  return useNovieHome().on ? 'shell.mode.novie' : MODE_LABEL.agent;
}
/** What Make is called where it sits in the Agents menu (the phone). Once the tab really is Novie it becomes "What she made": change it here, together with the name above. */
export const AGENTS_MAKE_LABEL = 'shell.make.title' as const;
/** A mode is a view of the current route. Only an explicit choice changes the next
 * start page. Return addresses stay in this tab and never enter preferences.
 * Each mode returns to the last page OF THAT MODE: Chat to a chat or a project, Agents to an Agents page, Diary to a Diary page. Engine, Settings,
 * Assistants and the other pages that belong to no mode are never a return target (they used to be stored as the Chat target). Novie is the exception: her
 * entry is her name, so it always opens the talk with her, never the page of earlier tasks he last looked at.
 * `settled` says whether `canOpen` is final: it is once the Agents probe has answered (for anyone, an administrator included),
 * so a bare visit waits for it instead of landing on Chat once before the answer arrives.
 * Where Noevia is Novie's (novie-home.ts), a bare visit always opens on her, whatever was chosen last. */
export function useStartMode(userId: string, canOpen: boolean, settled = true) {
  const key = 'startMode.' + userId;
  const novie = useNovieHome();
  const [landing, setLanding] = useState(() =>
    !window.location.hash && (readPref<string>(key, 'agent') !== 'classic' || lastHome(userId) === 'novie'));
  /** Still the visit without an address, with nowhere chosen yet. */
  const bare = useRef(!window.location.hash);
  const last = useRef<Record<Mode, string>>({
    agent: '#/agents',
    classic: '#/chat',
    code: '#/code',
    diary: '#/diary',
  });

  useEffect(() => {
    // Someone went somewhere while we waited: that address wins.
    if (window.location.hash) bare.current = false;
    if (bare.current && novie.known) {
      bare.current = false;
      // Chat may already be on the page (the first visit since she is here): what he has begun to write there stays in front of him.
      if (novie.on && (landing || !document.querySelector<HTMLTextAreaElement>('main textarea')?.value)) { window.location.replace('#/agents'); setLanding(false); return; }
    }
    if (!landing) return;
    if (window.location.hash) { setLanding(false); return; }
    if (!novie.known && lastHome(userId) === 'novie') return;
    if (readPref<string>(key, 'agent') === 'classic') { setLanding(false); return; }
    if (canOpen) { window.location.replace('#/agents'); setLanding(false); return; }
    // No Agents for this person: the bare visit stays on Chat, its address untouched.
    if (settled && (novie.known || novie.failed)) setLanding(false);
  }, [landing, canOpen, settled, novie.on, novie.known, novie.failed, key, userId]);

  useEffect(() => {
    const remember = () => {
      const hash = window.location.hash;
      const route = parseHash(hash);
      // Commands, unknown addresses and embedded apps have their own return rules.
      // He went somewhere while the server was still being asked: the page follows at once.
      if (hash) { bare.current = false; setLanding(false); }
      if (!hash) last.current.classic = '#/chat';
      const mode = route.known ? modeOfRoute(route.surface, null) : null;
      if (mode) last.current[mode] = hash;
    };
    remember();
    window.addEventListener('hashchange', remember);
    return () => window.removeEventListener('hashchange', remember);
  }, []);

  const choose = (mode: Mode) => {
    setModeIntent(mode);
    // Code and Diary are places to go, not a start page: only Agents and Chat are remembered as where the next visit begins.
    if (mode !== 'diary' && mode !== 'code') writePref(key, mode);
    window.location.hash = novie.on && mode === 'agent' ? '#/agents' : last.current[mode];
  };
  return { landing, choose, key };
}
