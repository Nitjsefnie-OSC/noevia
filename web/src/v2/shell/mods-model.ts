// Declarative theme mods: strict allowlisted schema, hostile-input refusal, and per-device list operations.
// Pure TypeScript (no React, no DOM) so unit tests run directly in Node.

export const MODS_STORAGE_KEY = 'mods';
export const MAX_MOD_JSON_BYTES = 16_384;
export const MAX_INSTALLED_MODS = 32;

export const THEME_COLOR_TOKENS = ['bg', 'surface', 'text', 'accent'] as const;
export type ThemeColorToken = (typeof THEME_COLOR_TOKENS)[number];

export const MOD_RADII = ['sharp', 'default', 'soft'] as const;
export type ModRadius = (typeof MOD_RADII)[number];

export const MOD_UI_FONTS = ['inter', 'system', 'geometric', 'technical'] as const;
export type ModUiFont = (typeof MOD_UI_FONTS)[number];

export const MOD_DISPLAY_FONTS = ['fraunces', 'editorial', 'sans'] as const;
export type ModDisplayFont = (typeof MOD_DISPLAY_FONTS)[number];

export const MOD_MONO_FONTS = ['jetbrains', 'system'] as const;
export type ModMonoFont = (typeof MOD_MONO_FONTS)[number];

export const THEME_TOKEN_KEYS = [
  'bg', 'surface', 'text', 'accent',
  'radius', 'fontUi', 'fontDisplay', 'fontMono',
] as const;
export type ThemeTokenKey = (typeof THEME_TOKEN_KEYS)[number];

export type ThemeModTokens = {
  bg?: string;
  surface?: string;
  text?: string;
  accent?: string;
  radius?: ModRadius;
  fontUi?: ModUiFont;
  fontDisplay?: ModDisplayFont;
  fontMono?: ModMonoFont;
};

export type InstalledMod = {
  id: string;
  name: string;
  version: string;
  enabled: boolean;
  theme: ThemeModTokens;
  /** Its colours are off because a theme was picked after it; the rest of it goes on. */
  colorsOff?: true;
};

export type ModImportError = 'invalid' | 'keys' | 'unsafe' | 'value' | 'empty' | 'size';

export type ModImportResult =
  | { ok: true; mod: InstalledMod }
  | { ok: false; error: ModImportError; badKeys?: string[]; field?: string };

const ALLOWED_TOP_KEYS = new Set<string>(['name', 'version', 'theme']);
const ALLOWED_THEME_KEYS = new Set<string>(THEME_TOKEN_KEYS);
const COLOR_KEY_SET = new Set<string>(THEME_COLOR_TOKENS);

const STRICT_HEX6 = /^#[0-9a-f]{6}$/i;
const VERSION_RE = /^[0-9]+(?:\.[0-9]+){0,2}(?:-[a-zA-Z0-9.-]+)?$/;
const CONTROL_CHARS = /[\u0000-\u001f\u007f]/;
const FORBIDDEN_CSS = /(?:url\s*\(|@import\b|expression\s*\(|javascript\s*:|data\s*:|https?:\/\/|\/\/|var\s*\(|;|\/\*|\*\/|[{}<>\\])/i;

function isPlainObject(v: unknown): v is Record<string, unknown> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}

/** Reject CSS text, URLs, at-rules, expressions, or control characters anywhere in a mod string. */
export function hasForbiddenCss(value: string): boolean {
  return CONTROL_CHARS.test(value) || FORBIDDEN_CSS.test(value);
}

function makeModId(name: string): string {
  const slug = name.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 24) || 'mod';
  return `mod-${slug}-${Date.now().toString(36)}`;
}

function validateThemeObject(rawTheme: unknown):
  | { ok: true; theme: ThemeModTokens }
  | { ok: false; error: ModImportError; badKeys?: string[]; field?: string } {
  if (!isPlainObject(rawTheme)) return { ok: false, error: 'invalid' };

  const keys = Object.keys(rawTheme);
  const badKeys = keys.filter((k) => !ALLOWED_THEME_KEYS.has(k));
  if (badKeys.length > 0) return { ok: false, error: 'keys', badKeys };
  if (keys.length === 0) return { ok: false, error: 'empty' };

  const theme: ThemeModTokens = {};
  for (const key of keys as ThemeTokenKey[]) {
    const rawVal = rawTheme[key];
    if (typeof rawVal !== 'string') return { ok: false, error: 'value', field: key };
    const val = rawVal.trim();
    if (!val) return { ok: false, error: 'value', field: key };
    if (hasForbiddenCss(val)) return { ok: false, error: 'unsafe', field: key };

    if (COLOR_KEY_SET.has(key)) {
      if (!STRICT_HEX6.test(val)) return { ok: false, error: 'value', field: key };
      theme[key as ThemeColorToken] = val.toLowerCase();
    } else if (key === 'radius') {
      if (!(MOD_RADII as readonly string[]).includes(val)) return { ok: false, error: 'value', field: key };
      theme.radius = val as ModRadius;
    } else if (key === 'fontUi') {
      if (!(MOD_UI_FONTS as readonly string[]).includes(val)) return { ok: false, error: 'value', field: key };
      theme.fontUi = val as ModUiFont;
    } else if (key === 'fontDisplay') {
      if (!(MOD_DISPLAY_FONTS as readonly string[]).includes(val)) return { ok: false, error: 'value', field: key };
      theme.fontDisplay = val as ModDisplayFont;
    } else if (key === 'fontMono') {
      if (!(MOD_MONO_FONTS as readonly string[]).includes(val)) return { ok: false, error: 'value', field: key };
      theme.fontMono = val as ModMonoFont;
    }
  }
  return { ok: true, theme };
}

/** Parse and strictly validate a declarative theme mod JSON document. */
export function parseThemeModJson(raw: string): ModImportResult {
  if (typeof raw !== 'string') return { ok: false, error: 'invalid' };
  if (raw.length > MAX_MOD_JSON_BYTES) return { ok: false, error: 'size' };
  const trimmed = raw.trim();
  if (!trimmed) return { ok: false, error: 'invalid' };

  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch {
    return { ok: false, error: 'invalid' };
  }
  if (!isPlainObject(parsed)) return { ok: false, error: 'invalid' };

  const topKeys = Object.keys(parsed);
  const badTop = topKeys.filter((k) => !ALLOWED_TOP_KEYS.has(k));
  if (badTop.length > 0) return { ok: false, error: 'keys', badKeys: badTop };

  if (typeof parsed.name !== 'string') return { ok: false, error: 'invalid', field: 'name' };
  const name = parsed.name.trim();
  if (!name || name.length > 48) return { ok: false, error: 'value', field: 'name' };
  if (hasForbiddenCss(name)) return { ok: false, error: 'unsafe', field: 'name' };

  if (typeof parsed.version !== 'string') return { ok: false, error: 'invalid', field: 'version' };
  const version = parsed.version.trim();
  if (!version || version.length > 24) return { ok: false, error: 'value', field: 'version' };
  if (hasForbiddenCss(version)) return { ok: false, error: 'unsafe', field: 'version' };
  if (!VERSION_RE.test(version)) return { ok: false, error: 'value', field: 'version' };

  const themeRes = validateThemeObject(parsed.theme);
  if (!themeRes.ok) return themeRes;

  return {
    ok: true,
    mod: {
      id: makeModId(name),
      name,
      version,
      enabled: true,
      theme: themeRes.theme,
    },
  };
}

/** Re-validate persisted mods from storage so tampered or stale entries can never load. */
export function normalizeInstalledMods(raw: unknown): InstalledMod[] {
  if (!Array.isArray(raw)) return [];
  const out: InstalledMod[] = [];
  const seenIds = new Set<string>();
  const seenNames = new Set<string>();
  for (const item of raw) {
    if (out.length >= MAX_INSTALLED_MODS) break;
    if (!isPlainObject(item)) continue;
    if (typeof item.id !== 'string' || !item.id.trim() || item.id.length > 64) continue;
    if (typeof item.name !== 'string' || typeof item.version !== 'string') continue;
    const name = item.name.trim();
    const version = item.version.trim();
    if (!name || name.length > 48 || hasForbiddenCss(name)) continue;
    if (!version || version.length > 24 || hasForbiddenCss(version) || !VERSION_RE.test(version)) continue;
    const themeRes = validateThemeObject(item.theme);
    if (!themeRes.ok) continue;
    const id = item.id.trim();
    const nameKey = name.toLowerCase();
    if (seenIds.has(id) || seenNames.has(nameKey)) continue;
    seenIds.add(id);
    seenNames.add(nameKey);
    out.push({
      id,
      name,
      version,
      enabled: item.enabled === true,
      ...(item.colorsOff === true ? { colorsOff: true as const } : {}),
      theme: themeRes.theme,
    });
  }
  return out;
}

/** Install a mod, or replace an existing one with the same name (case-insensitively) and turn it on. */
export function upsertMod(list: readonly InstalledMod[], mod: InstalledMod): InstalledMod[] {
  const key = mod.name.toLowerCase();
  const idx = list.findIndex((m) => m.name.toLowerCase() === key);
  if (idx >= 0) {
    return list.map((m, i) => (i === idx ? { ...mod, id: m.id, enabled: true } : m));
  }
  return [...list, { ...mod, enabled: true }].slice(-MAX_INSTALLED_MODS);
}

/** Turn an installed mod on or off. */
export function toggleMod(list: readonly InstalledMod[], id: string, enabled?: boolean): InstalledMod[] {
  return list.map((m) => {
    if (m.id !== id) return m;
    const on = enabled === undefined ? !m.enabled : enabled;
    const { colorsOff, ...rest } = m;
    return { ...rest, enabled: on, ...(colorsOff && !on ? { colorsOff } : {}) }; // switching a mod on means all of it
  });
}

/** Remove an installed mod by id. */
export function removeMod(list: readonly InstalledMod[], id: string): InstalledMod[] {
  return list.filter((m) => m.id !== id);
}

const isColorToken = (key: ThemeTokenKey): boolean => (THEME_COLOR_TOKENS as readonly string[]).includes(key);
/** The mods that set colours right now. `page`: only those that set the page, the cards or the text, and so decide light or dark. */
export function coloringMods(list: readonly InstalledMod[], page = false): InstalledMod[] {
  return list.filter((m) => m.enabled && !m.colorsOff && THEME_COLOR_TOKENS.some((k) => m.theme[k] !== undefined && (!page || k !== 'accent')));
}
/** Switches the colours of these mods on or off. Nothing is removed. */
export function setModColors(list: readonly InstalledMod[], ids: readonly string[], on: boolean): InstalledMod[] {
  return list.map((m) => {
    if (!ids.includes(m.id)) return m;
    const { colorsOff: _was, ...rest } = m;
    return on ? rest : { ...rest, colorsOff: true };
  });
}

/** Merge active theme token overrides from all enabled mods in order, or null when none are active. */
export function resolveThemeModOverrides(list: readonly InstalledMod[]): ThemeModTokens | null {
  const merged: ThemeModTokens = {};
  let hasAny = false;
  for (const mod of list) {
    if (!mod.enabled) continue;
    for (const key of THEME_TOKEN_KEYS) {
      if (mod.colorsOff && isColorToken(key)) continue;
      const val = mod.theme[key];
      if (val !== undefined) {
        (merged as Record<string, string>)[key] = val;
        hasAny = true;
      }
    }
  }
  return hasAny ? merged : null;
}

/** Ordered list of theme token keys overridden by a mod (for display). */
export function modTokenKeys(mod: InstalledMod): ThemeTokenKey[] {
  return THEME_TOKEN_KEYS.filter((k) => mod.theme[k] !== undefined);
}
