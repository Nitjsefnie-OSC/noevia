// The sidebar shows one list per mode (Agents, Chat or Diary) in the same skeleton. Which mode a page belongs to is decided in one place,
// modeOfRoute in mode-intent.ts, and AppShell clamps it to the modes this person has; this only turns that mode into the list the rail draws.
import { AGENT_MODE, DIARY_MODE, type ModeIntent } from './mode-intent';

export type RailMode = 'agents' | 'chat' | 'diary';

export function railModeOf(mode: ModeIntent): RailMode {
  if (mode === AGENT_MODE) return 'agents';
  return mode === DIARY_MODE ? 'diary' : 'chat';
}
