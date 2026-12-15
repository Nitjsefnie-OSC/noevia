// Which mode a page that both modes share is being used in (redesign 1G slice 08). Engine is Machines in Agent mode and Models in
// Classic: the way in decides. Kept for this tab only (sessionStorage), never a preference and never part of an address.
import { useSyncExternalStore } from 'react';
import type { Surface } from './routes';
import { safeSession } from '../../shared/safe-storage';

export type ModeIntent = 'agent' | 'classic' | 'diary';
/** The two mode identifiers, so other files never spell the classic one out (tests/client/v2-no-classic-links). */
export const AGENT_MODE = 'agent' as const;
export const CLASSIC_MODE = 'classic' as const;
export const DIARY_MODE = 'diary' as const;

const KEY = 'noevia.v2.modeIntent';
const listeners = new Set<() => void>();

function read(): ModeIntent | null {
  const v = safeSession.getItem(KEY);
  return v === 'agent' || v === 'classic' || v === 'diary' ? v : null;
}

let current: ModeIntent | null = read();

export function getModeIntent(): ModeIntent | null {
  return current;
}

export function setModeIntent(next: ModeIntent): void {
  if (current === next) return;
  current = next;
  // safeSession keeps an in-memory copy when the browser has storage turned off, so this tab still follows the choice.
  safeSession.setItem(KEY, next);
  for (const l of listeners) l();
}

export function useModeIntent(): ModeIntent | null {
  return useSyncExternalStore(
    (onChange) => { listeners.add(onChange); return () => { listeners.delete(onChange); }; },
    () => current,
    () => null,
  );
}

/** The mode a page belongs to: Agents (and an embedded app) are Agent, Chat and Projects are Chat, Diary is Diary. A page that belongs to no mode
 *  (Engine, Assistants, Settings, AI, Make, Spaces) returns null: it keeps the mode you were in, and never becomes a return target (L38-004). */
export function modeOfRoute(surface: Surface | null, activeApp: string | null): ModeIntent | null {
  if (activeApp || surface === 'agents') return AGENT_MODE;
  if (surface === 'diary') return DIARY_MODE;
  if (surface === 'chat' || surface === 'projects') return CLASSIC_MODE;
  return null;
}

/** Agent mode: the Agents surface, an embedded app, or Engine reached as Machines. Anything else, including Engine with no intent, is Classic. */
export function isAgentView(surface: Surface | null, activeApp: string | null, intent: ModeIntent | null): boolean {
  return !!activeApp || surface === 'agents' || (surface === 'engine' && intent === 'agent');
}
