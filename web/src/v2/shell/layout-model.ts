// Modular layout (Settings → Layout, 2026-11-28): pure data + helpers, no React, so the unit tests
// in tests/client/ui-v2-shell.test.cjs can load this file directly. Persisted as `noevia.v2.layout`.

export const RAIL_SECTIONS = [
  { id: 'quick', label: 'Quick actions', hint: 'New chat, Scheduled' },
  { id: 'surfaces', label: 'Surfaces', hint: 'The pages you can open' },
  { id: 'projects', label: 'Projects', hint: 'New project and pinned projects' },
  { id: 'recents', label: 'Recents', hint: 'All chats and the active filter' },
] as const;
export type RailSectionId = (typeof RAIL_SECTIONS)[number]['id'];
export type RailEntry = { id: RailSectionId; visible: boolean };

export const MODE_SWITCH = [
  { id: 'composer', label: 'Below composer' },
  { id: 'topbar', label: 'Top bar' },
  { id: 'hidden', label: 'Hidden' },
] as const;
export const SHOW_HIDE = [
  { id: 'show', label: 'Show' },
  { id: 'hide', label: 'Hide' },
] as const;
export const INSPECTOR_DEFAULT = [
  { id: 'auto', label: 'Auto' },
  { id: 'pinned', label: 'Pinned open' },
  { id: 'collapsed', label: 'Collapsed' },
] as const;
export const DENSITY = [
  { id: 'comfortable', label: 'Comfortable' },
  { id: 'compact', label: 'Compact' },
] as const;

/** The Agent rail's movable rows (redesign 1G slice 11). New task, More in Classic and the agent controls (Stop all agents) are locked:
 *  they never move or hide. Workflows covers the embedded apps (n8n, and Hermes next to it), each shown only while it answers. */
export const AGENT_RAIL_ITEMS = [{ id: 'tasks' }, { id: 'workflows' }, { id: 'machines' }, { id: 'activity' }] as const;
export type AgentRailId = (typeof AGENT_RAIL_ITEMS)[number]['id'];
export type AgentRailEntry = { id: AgentRailId; visible: boolean };

/** Layout presets from the 1G prototype schema. */
export const LAYOUT_PRESETS = [
  { id: 'standard' },
  { id: 'simple' },
  { id: 'pro' },
] as const;
export type LayoutPreset = (typeof LAYOUT_PRESETS)[number]['id'];

/** Home screen options from the 1G prototype schema. */
export const LAYOUT_HOMES = [
  { id: 'home' },
  { id: 'tasks' },
  { id: 'workflows' },
  { id: 'machines' },
  { id: 'activity' },
  { id: 'thread' },
  { id: 'make' },
] as const;
export type LayoutHome = (typeof LAYOUT_HOMES)[number]['id'];

/** Pinned side pane options (wide windows). */
export const LAYOUT_PINS = [
  { id: 'none' },
  { id: 'approvals' },
  { id: 'activity' },
  { id: 'files' },
  { id: 'brain' },
  { id: 'inference' },
] as const;
export type LayoutPin = (typeof LAYOUT_PINS)[number]['id'];

/** Status line items from the 1G prototype schema. */
export const LAYOUT_STATUS_ITEMS = [
  { id: 'engine' },
  { id: 'machine' },
  { id: 'quota' },
  { id: 'approvals' },
  { id: 'policy' },
] as const;
export type LayoutStatusItem = (typeof LAYOUT_STATUS_ITEMS)[number]['id'];

/** Agent Workspace Mode: how the Agents surface is laid out (choose-your-own-style preset). */
export const AGENT_MODES = [
  { id: 'briefing', label: 'Briefing Hub', hint: 'Opens with what matters: away summary, approvals, channels and task chips' },
  { id: 'stream', label: 'Minimal Stream', hint: 'One quiet stream; background work shows as small status dots' },
  { id: 'console', label: 'Operator Console', hint: 'Three panes: sessions, the live subagent run tree, workspace files with previews' },
] as const;
export type AgentMode = (typeof AGENT_MODES)[number]['id'];

export type Layout = {
  rail: RailEntry[];
  modeSwitch: (typeof MODE_SWITCH)[number]['id'];
  suggestions: (typeof SHOW_HIDE)[number]['id'];
  quickPills: (typeof SHOW_HIDE)[number]['id'];
  inspector: (typeof INSPECTOR_DEFAULT)[number]['id'];
  density: (typeof DENSITY)[number]['id'];
  agentMode: AgentMode;
  agentRail: AgentRailEntry[];
  agentRecent: (typeof SHOW_HIDE)[number]['id'];
  preset: LayoutPreset;
  homeView: LayoutHome;
  pin: LayoutPin;
  status: LayoutStatusItem[];
};

export const DEFAULT_LAYOUT: Layout = {
  rail: RAIL_SECTIONS.map((s) => ({ id: s.id, visible: true })),
  modeSwitch: 'composer',
  suggestions: 'show',
  quickPills: 'show',
  inspector: 'auto',
  density: 'comfortable',
  agentMode: 'briefing',
  agentRail: AGENT_RAIL_ITEMS.map((s) => ({ id: s.id, visible: true })),
  agentRecent: 'show',
  preset: 'standard',
  homeView: 'home',
  pin: 'none',
  status: [],
};

const pick = <T extends string>(options: readonly { id: T }[], value: unknown, fallback: T): T =>
  options.some((o) => o.id === value) ? (value as T) : fallback;

function normalizeDensity(value: unknown): (typeof DENSITY)[number]['id'] {
  if (value === 'cozy') return 'comfortable';
  return pick(DENSITY, value, DEFAULT_LAYOUT.density);
}

function normalizeStatus(stored: unknown): LayoutStatusItem[] {
  if (!Array.isArray(stored)) return [];
  const valid = new Set<string>(LAYOUT_STATUS_ITEMS.map((s) => s.id));
  const seen = new Set<string>();
  const out: LayoutStatusItem[] = [];
  for (const item of stored) {
    if (typeof item !== 'string' || !valid.has(item) || seen.has(item)) continue;
    seen.add(item);
    out.push(item as LayoutStatusItem);
  }
  return out;
}

/** A stored layout made safe: unknown values fall back, duplicate or unknown rail ids drop, missing ones append visible. */
export function normalizeLayout(stored: unknown): Layout {
  const s = (stored && typeof stored === 'object' ? stored : {}) as Partial<Record<keyof Layout, unknown>>;
  const ids = RAIL_SECTIONS.map((r) => r.id) as string[];
  const seen = new Set<string>();
  const rail: RailEntry[] = [];
  for (const e of Array.isArray(s.rail) ? s.rail : []) {
    const id = (e as RailEntry | null)?.id;
    if (typeof id !== 'string' || !ids.includes(id) || seen.has(id)) continue;
    seen.add(id);
    rail.push({ id: id as RailSectionId, visible: (e as RailEntry).visible !== false });
  }
  for (const id of ids) if (!seen.has(id)) rail.push({ id: id as RailSectionId, visible: true });
  return {
    rail,
    modeSwitch: pick(MODE_SWITCH, s.modeSwitch, DEFAULT_LAYOUT.modeSwitch),
    suggestions: pick(SHOW_HIDE, s.suggestions, DEFAULT_LAYOUT.suggestions),
    quickPills: pick(SHOW_HIDE, s.quickPills, DEFAULT_LAYOUT.quickPills),
    inspector: pick(INSPECTOR_DEFAULT, s.inspector, DEFAULT_LAYOUT.inspector),
    density: normalizeDensity(s.density),
    agentMode: pick(AGENT_MODES, s.agentMode, DEFAULT_LAYOUT.agentMode),
    agentRail: normalizeEntries(s.agentRail, AGENT_RAIL_ITEMS.map((r) => r.id)),
    agentRecent: pick(SHOW_HIDE, s.agentRecent, DEFAULT_LAYOUT.agentRecent),
    preset: pick(LAYOUT_PRESETS, s.preset, DEFAULT_LAYOUT.preset),
    homeView: pick(LAYOUT_HOMES, s.homeView ?? (s as Record<string, unknown>)['home'], DEFAULT_LAYOUT.homeView),
    pin: pick(LAYOUT_PINS, s.pin, DEFAULT_LAYOUT.pin),
    status: normalizeStatus(s.status),
  };
}

/** A stored row list made safe: unknown or repeated ids drop, missing ones append visible, in their default order. */
function normalizeEntries<T extends string>(stored: unknown, ids: readonly T[]): { id: T; visible: boolean }[] {
  const seen = new Set<string>();
  const out: { id: T; visible: boolean }[] = [];
  for (const e of Array.isArray(stored) ? stored : []) {
    const id = (e as { id?: unknown } | null)?.id;
    if (typeof id !== 'string' || !(ids as readonly string[]).includes(id) || seen.has(id)) continue;
    seen.add(id);
    out.push({ id: id as T, visible: (e as { visible?: unknown }).visible !== false });
  }
  for (const id of ids) if (!seen.has(id)) out.push({ id, visible: true });
  return out;
}

/** Apply a named layout preset (Simple, Standard, Pro) to real, live layout settings. */
export function applyLayoutPreset(current: Layout, preset: LayoutPreset): Layout {
  if (preset === 'simple') {
    return {
      ...current,
      preset: 'simple',
      density: 'comfortable',
      inspector: 'collapsed',
      quickPills: 'hide',
      suggestions: 'show',
      agentRecent: 'hide',
      agentRail: AGENT_RAIL_ITEMS.map((s) => ({ id: s.id, visible: s.id === 'tasks' })),
      homeView: 'thread',
      pin: 'none',
      status: [],
    };
  }
  if (preset === 'pro') {
    return {
      ...current,
      preset: 'pro',
      density: 'compact',
      inspector: 'pinned',
      quickPills: 'show',
      suggestions: 'hide',
      agentRecent: 'show',
      agentRail: AGENT_RAIL_ITEMS.map((s) => ({ id: s.id, visible: true })),
      homeView: 'home',
      pin: 'inference',
      status: ['engine', 'machine', 'approvals'],
    };
  }
  return {
    ...current,
    preset: 'standard',
    density: 'comfortable',
    inspector: 'auto',
    quickPills: 'show',
    suggestions: 'show',
    agentRecent: 'show',
    agentRail: AGENT_RAIL_ITEMS.map((s) => ({ id: s.id, visible: true })),
    homeView: 'home',
    pin: 'none',
    status: [],
  };
}

/** Toggle a single status-line item on or off, preserving canonical order. */
export function toggleLayoutStatus(list: LayoutStatusItem[], item: LayoutStatusItem): LayoutStatusItem[] {
  const has = list.includes(item);
  const next = has ? list.filter((x) => x !== item) : [...list, item];
  return LAYOUT_STATUS_ITEMS.map((s) => s.id).filter((id) => next.includes(id));
}

/** Move the Agent rail row at `from` to `to` (drag and drop); out-of-range indexes leave the order alone. */
export function reorderAgentRail(list: AgentRailEntry[], from: number, to: number): AgentRailEntry[] {
  if (from === to || from < 0 || to < 0 || from >= list.length || to >= list.length) return list;
  const next = list.slice();
  const [moved] = next.splice(from, 1);
  next.splice(to, 0, moved);
  return next;
}
export function moveAgentRail(list: AgentRailEntry[], id: AgentRailId, delta: -1 | 1): AgentRailEntry[] {
  const i = list.findIndex((e) => e.id === id);
  return i < 0 ? list : reorderAgentRail(list, i, i + delta);
}
export function setAgentRailVisible(list: AgentRailEntry[], id: AgentRailId, visible: boolean): AgentRailEntry[] {
  return list.map((e) => (e.id === id ? { ...e, visible } : e));
}

/** Move the section at `from` to index `to` (drag and drop); out-of-range indexes leave the order alone. */
export function reorderRail(rail: RailEntry[], from: number, to: number): RailEntry[] {
  if (from === to || from < 0 || to < 0 || from >= rail.length || to >= rail.length) return rail;
  const next = rail.slice();
  const [item] = next.splice(from, 1);
  next.splice(to, 0, item);
  return next;
}

/** Move Up (-1) / Move Down (+1). */
export function moveRailSection(rail: RailEntry[], id: RailSectionId, delta: -1 | 1): RailEntry[] {
  const i = rail.findIndex((e) => e.id === id);
  return i < 0 ? rail : reorderRail(rail, i, i + delta);
}

export function setRailVisible(rail: RailEntry[], id: RailSectionId, visible: boolean): RailEntry[] {
  return rail.map((e) => (e.id === id ? { ...e, visible } : e));
}

/** The sections the rail draws, in order. Collapsed rails only draw the icon sections. */
export function visibleRailSections(rail: RailEntry[], collapsed = false): RailSectionId[] {
  return rail.filter((e) => e.visible && (!collapsed || e.id === 'quick' || e.id === 'surfaces')).map((e) => e.id);
}

/* ---- Named saves ---- */

export type SavedLayout = {
  id: string;
  name: string;
  layout: Layout;
};

const MAX_SAVED_LAYOUTS = 20;
const MAX_SAVED_NAME = 32;

/** Normalise persisted named layouts, dropping corrupt entries. */
export function normalizeSavedLayouts(stored: unknown): SavedLayout[] {
  if (!Array.isArray(stored)) return [];
  const out: SavedLayout[] = [];
  const seen = new Set<string>();
  for (const item of stored) {
    if (!item || typeof item !== 'object') continue;
    const raw = item as { id?: unknown; name?: unknown; layout?: unknown };
    const name = typeof raw.name === 'string' ? raw.name.trim().slice(0, MAX_SAVED_NAME) : '';
    if (!name) continue;
    const id = typeof raw.id === 'string' && raw.id.trim() ? raw.id.trim() : `saved-${out.length + 1}`;
    if (seen.has(id)) continue;
    seen.add(id);
    out.push({ id, name, layout: normalizeLayout(raw.layout) });
    if (out.length >= MAX_SAVED_LAYOUTS) break;
  }
  return out;
}

/** Save or update a named layout (case-insensitive name match updates in place). */
export function saveNamedLayout(list: SavedLayout[], rawName: string, layout: Layout): SavedLayout[] {
  const name = rawName.trim().slice(0, MAX_SAVED_NAME);
  if (!name) return list;
  const lower = name.toLowerCase();
  const clean = normalizeLayout(layout);
  const existing = list.findIndex((s) => s.name.toLowerCase() === lower);
  if (existing >= 0) {
    return list.map((s, i) => (i === existing ? { ...s, name, layout: clean } : s));
  }
  const id = `saved-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
  return [{ id, name, layout: clean }, ...list].slice(0, MAX_SAVED_LAYOUTS);
}

export function deleteNamedLayout(list: SavedLayout[], id: string): SavedLayout[] {
  return list.filter((s) => s.id !== id);
}

/* ---- Allowlisted JSON export / import ---- */

const ALLOWED_WRAPPER_KEYS = new Set(['name', 'layout']);
const ALLOWED_LAYOUT_KEYS = new Set(['preset', 'nav', 'home', 'density', 'pin', 'status', 'edited']);
const ALLOWED_NAV_IDS = new Set<string>([
  ...AGENT_RAIL_ITEMS.map((r) => r.id),
  'recent',
  'home',
  'thread',
  'make',
  'cmore',
]);

export type LayoutImportResult =
  | { ok: true; layout: Layout; name: string }
  | { ok: false; error: 'json' | 'shape' | 'keys'; badKeys?: string[] };

/** Export the portable allowlisted layout JSON (prototype schema: preset, nav, home, density, pin, status). */
export function exportLayoutJson(layout: Layout, name = 'My layout'): string {
  const nav: [string, 0 | 1][] = [
    ...layout.agentRail.map((e): [string, 0 | 1] => [e.id, e.visible ? 1 : 0]),
    ['recent', layout.agentRecent === 'show' ? 1 : 0],
  ];
  return JSON.stringify(
    {
      name,
      layout: {
        preset: layout.preset,
        nav,
        home: layout.homeView,
        density: layout.density,
        pin: layout.pin,
        status: layout.status,
      },
    },
    null,
    2,
  );
}

/** Parse and validate an imported layout JSON string. Strictly allowlists keys; rejects anything outside the schema. */
export function importLayoutJson(raw: string, base: Layout = DEFAULT_LAYOUT): LayoutImportResult {
  const text = raw.trim();
  if (!text) return { ok: false, error: 'json' };
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return { ok: false, error: 'json' };
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    return { ok: false, error: 'shape' };
  }

  const obj = parsed as Record<string, unknown>;
  let name = '';
  let layoutObj: Record<string, unknown>;

  if ('layout' in obj) {
    const badTop = Object.keys(obj).filter((k) => !ALLOWED_WRAPPER_KEYS.has(k));
    if (badTop.length > 0) return { ok: false, error: 'keys', badKeys: badTop };
    if (!obj.layout || typeof obj.layout !== 'object' || Array.isArray(obj.layout)) {
      return { ok: false, error: 'shape' };
    }
    if (obj.name !== undefined && typeof obj.name !== 'string') {
      return { ok: false, error: 'shape' };
    }
    name = typeof obj.name === 'string' ? obj.name.trim().slice(0, MAX_SAVED_NAME) : '';
    layoutObj = obj.layout as Record<string, unknown>;
  } else {
    layoutObj = obj;
  }

  const badKeys = Object.keys(layoutObj).filter((k) => !ALLOWED_LAYOUT_KEYS.has(k));
  if (badKeys.length > 0) return { ok: false, error: 'keys', badKeys };

  if (!Array.isArray(layoutObj.nav)) return { ok: false, error: 'shape' };

  const agentIds = new Set<string>(AGENT_RAIL_ITEMS.map((r) => r.id));
  const navEntries: AgentRailEntry[] = [];
  let agentRecent: (typeof SHOW_HIDE)[number]['id'] = base.agentRecent;

  for (const row of layoutObj.nav) {
    if (!Array.isArray(row) || row.length < 2) return { ok: false, error: 'shape' };
    const [id, flag] = row;
    if (typeof id !== 'string' || !ALLOWED_NAV_IDS.has(id)) return { ok: false, error: 'shape' };
    if (flag !== 0 && flag !== 1 && typeof flag !== 'boolean') return { ok: false, error: 'shape' };
    const visible = Boolean(flag);
    if (id === 'recent') {
      agentRecent = visible ? 'show' : 'hide';
    } else if (agentIds.has(id)) {
      navEntries.push({ id: id as AgentRailId, visible });
    }
  }

  if (layoutObj.preset !== undefined && !LAYOUT_PRESETS.some((p) => p.id === layoutObj.preset)) {
    return { ok: false, error: 'shape' };
  }
  const rawHome = layoutObj['home'];
  if (rawHome !== undefined && !LAYOUT_HOMES.some((h) => h.id === rawHome)) {
    return { ok: false, error: 'shape' };
  }
  if (layoutObj.density !== undefined && layoutObj.density !== 'cozy' && !DENSITY.some((d) => d.id === layoutObj.density)) {
    return { ok: false, error: 'shape' };
  }
  if (layoutObj.pin !== undefined && !LAYOUT_PINS.some((p) => p.id === layoutObj.pin)) {
    return { ok: false, error: 'shape' };
  }
  if (layoutObj.status !== undefined) {
    if (!Array.isArray(layoutObj.status)) return { ok: false, error: 'shape' };
    const validStatus = new Set<string>(LAYOUT_STATUS_ITEMS.map((s) => s.id));
    if (!layoutObj.status.every((s) => typeof s === 'string' && validStatus.has(s))) {
      return { ok: false, error: 'shape' };
    }
  }

  const next = normalizeLayout({
    ...base,
    preset: layoutObj.preset ?? base.preset,
    homeView: rawHome ?? base.homeView,
    density: layoutObj.density ?? base.density,
    pin: layoutObj.pin ?? base.pin,
    status: layoutObj.status ?? base.status,
    agentRail: navEntries,
    agentRecent,
  });

  return { ok: true, layout: next, name };
}

/* ---- Undo / Redo history ---- */

export type LayoutHistory = {
  undo: Layout[];
  redo: Layout[];
};

const MAX_HISTORY = 50;

export const EMPTY_HISTORY: LayoutHistory = { undo: [], redo: [] };

export function pushHistory(hist: LayoutHistory, prev: Layout): LayoutHistory {
  const undo = [...hist.undo, prev];
  if (undo.length > MAX_HISTORY) undo.shift();
  return { undo, redo: [] };
}

export function undoHistory(hist: LayoutHistory, current: Layout): { next: Layout; hist: LayoutHistory } | null {
  if (hist.undo.length === 0) return null;
  const undo = hist.undo.slice(0, -1);
  const next = hist.undo[hist.undo.length - 1];
  return { next, hist: { undo, redo: [...hist.redo, current] } };
}

export function redoHistory(hist: LayoutHistory, current: Layout): { next: Layout; hist: LayoutHistory } | null {
  if (hist.redo.length === 0) return null;
  const redo = hist.redo.slice(0, -1);
  const next = hist.redo[hist.redo.length - 1];
  return { next, hist: { undo: [...hist.undo, current], redo } };
}

/** Everything "Reset UI to default" clears (keys under the noevia.v2. prefix). */
export const RESET_PREF_KEYS = ['appearance', 'layout', 'savedLayouts', 'mods', 'theme', 'railCollapsed', 'inspectorOpen'] as const;

export function clearUiPrefs(storage: Pick<Storage, 'removeItem'>, prefix = 'noevia.v2.'): void {
  for (const k of RESET_PREF_KEYS) {
    try {
      storage.removeItem(prefix + k);
    } catch {
      /* storage can be unavailable (private mode) */
    }
  }
}
