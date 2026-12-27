// Whether Noevia is Novie's for this account: one answer, from the server (`novieTab`: her door is installed, switched on, and for this account). It alone decides
// the start page, the order of the tabs, their names and what the menu holds. AppShell asks once and hands it down.
import { createContext, useContext, useMemo, useRef } from 'react';
import { useFeature } from '../data/features';
import { HOME_KEY } from '../data/first-load';
import { readPref, writePref } from '../lib/persist';
import { AGENT_MODE, CLASSIC_MODE, CODE_MODE, DIARY_MODE, type ModeIntent } from './mode-intent';

/** `known` is false until the server has answered: then nothing of hers is shown yet. `failed`: it was asked and nothing came; it is asked again. */
export interface NovieHome { on: boolean; known: boolean; failed?: boolean }
export const NovieHomeContext = createContext<NovieHome | null>(null);
export function useNovieHome(): NovieHome {
  const own = useAskNovieHome();
  return useContext(NovieHomeContext) ?? own;
}
/** The asking itself. A read that failed is no answer, and takes back none that was there. */
export function useAskNovieHome(): NovieHome {
  const { on, known, failed } = useFeature('novieTab');
  const last = useRef<boolean | null>(null);
  if (known && !failed) last.current = on;
  const said = last.current;
  return useMemo(() => ({ on: said === true, known: said !== null, failed: failed && said === null }), [said, failed]);
}

/** Whose start page this is: hers, the old Agents page's, or (an account with neither) Chat's. */
export type Home = 'novie' | 'agents' | 'chat';
export const TAB_ORDER: Record<Home, readonly ModeIntent[]> = {
  novie: [DIARY_MODE, CLASSIC_MODE, AGENT_MODE, CODE_MODE],
  agents: [AGENT_MODE, CLASSIC_MODE, CODE_MODE, DIARY_MODE],
  chat: [DIARY_MODE, CLASSIC_MODE, CODE_MODE],
};

/** The last answer, only for where things stand while the server is asked again: it opens nothing and names nothing. */
export const lastHome = (userId: string): Home => {
  const was = readPref<string>(HOME_KEY + userId, 'agents');
  return was === 'novie' || was === 'chat' ? was : 'agents';
};
export const keepHome = (userId: string, home: Home): void => { if (lastHome(userId) !== home) writePref(HOME_KEY + userId, home); };
