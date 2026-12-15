// "Show unfinished features" (docs/qa/v2-ia-proposal-2026-11-29.md): pure rules, no imports, so the
// unit tests in tests/client/v2-unfinished.test.cjs load this file directly (Node type stripping).
// The switch only ever gates a real feature that is still in beta (for example the Stream and Console Agents layouts and the Run panel).
// Nothing with sample data, and nothing that looks real but does nothing, is behind it: those controls are removed, not hidden.

/** Stored under the shared `noevia.v2.` prefix (lib/persist.ts): the full key is `noevia.v2.showUnfinished`. */
export const SHOW_UNFINISHED_PREF = 'showUnfinished';
export const SHOW_UNFINISHED_KEY = `noevia.v2.${SHOW_UNFINISHED_PREF}`;

/** The stored text is JSON (`true`); anything else, including nothing at all, means OFF. */
export function parseShowUnfinished(raw: string | null | undefined): boolean {
  return raw === 'true';
}

/** The switch is an administrator's tool: for anyone else the stored value is ignored. */
export function effectiveShowUnfinished(stored: boolean, isAdmin: boolean): boolean {
  return stored && isAdmin;
}

export type SurfaceId = 'chat' | 'agents' | 'projects' | 'diary' | 'engine' | 'spaces' | 'assistants' | 'ai' | 'make' | 'settings';

export interface NavFacts {
  /** The effective switch (stored value and administrator). */
  unfinished: boolean;
  /** `/api/agents/*` answered (a 404 means the backend is off, or this account is not allowed). */
  agentsAvailable: boolean;
  isAdmin: boolean;
  diaryEnabled: boolean;
  /** `/api/spaces` answered with its list for this account (a 404 means this server does not have Spaces). Not behind the unfinished switch: it is a real feature. */
  spacesAvailable?: boolean;
  /** Same for `/api/specialists` (Assistants). */
  assistantsAvailable?: boolean;
  /** Single-pane AI surface (members read-only): `aiPane` + `aiProviders` on and `/api/providers/drivers` + `/status` answered. */
  aiAvailable?: boolean;
  /** An administrator on a server that answers `GET /api/model-library`: the AI page opens with the Library even when the providers routes are missing. */
  libraryAvailable?: boolean;
}

/**
 * Which surfaces have something real to show.
 * Agents: only where the server confirms it is on for this account (the availability probe answered). Not for an administrator or the switch alone: with the
 * backend off or the account not allowed, every /api/agents/* call is a 404 by design, so the page opens as one "not switched on" panel instead (AgentsOff).
 * Diary: only for an account that has Diary switched on.
 */
export function surfaceVisible(surface: SurfaceId, f: NavFacts): boolean {
  switch (surface) {
    case 'agents': return f.agentsAvailable;
    case 'diary': return f.unfinished || f.diaryEnabled;
    case 'spaces': return f.spacesAvailable === true;
    case 'assistants': return f.assistantsAvailable === true;
    case 'ai': return f.aiAvailable === true || f.libraryAvailable === true;
    default: return true;
  }
}

const SURFACE_NAMES: [SurfaceId, string][] = [['chat', 'Chat'], ['agents', 'Agents'], ['projects', 'Projects'], ['diary', 'Diary'], ['assistants', 'Assistants'], ['ai', 'AI'], ['engine', 'Engine']];

/** The surfaces this person's navigation offers, in rail order (Spaces is reached by link only), as one line ("Chat, Projects, Diary, Engine"): what Settings > Layout lists under Surfaces. */
export function surfaceListHint(f: NavFacts, nameOf: (id: SurfaceId) => string = (id) => SURFACE_NAMES.find(([s]) => s === id)?.[1] ?? id): string {
  return SURFACE_NAMES.filter(([id]) => surfaceVisible(id, f)).map(([id]) => nameOf(id)).join(', ');
}

/** A surface that is hidden (deep link, old bookmark, switch turned off while open) falls back to Chat. */
export function resolveSurface(surface: SurfaceId, f: NavFacts): SurfaceId {
  return surfaceVisible(surface, f) ? surface : 'chat';
}

export type QuickActionId = 'new';
