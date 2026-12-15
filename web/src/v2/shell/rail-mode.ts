// The sidebar shows one list per mode (Agents, Chat or Diary) in the same skeleton. Which mode a page belongs to is decided in one place,
// modeOfRoute in mode-intent.ts; this only turns that mode into the list the rail draws.
import { AGENT_MODE, DIARY_MODE, type ModeIntent } from './mode-intent';

export type RailMode = 'agents' | 'chat' | 'diary';

/** The list the rail draws for a mode. Agents falls back to Chat where the account cannot open it. */
export function railModeOf(mode: ModeIntent, canOpenAgents: boolean): RailMode {
  if (mode === AGENT_MODE) return canOpenAgents ? 'agents' : 'chat';
  return mode === DIARY_MODE ? 'diary' : 'chat';
}
