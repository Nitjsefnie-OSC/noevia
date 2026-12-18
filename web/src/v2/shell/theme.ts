import { useEffect } from 'react';
import { usePref } from '../lib/persist';
import { segDeviceTones, segTones } from '../lib/seg-tones';
import type { ThemeModTokens } from './mods-model';

export type ThemeChoice = 'system' | 'light' | 'dark';

// Curated presets: the palettes themselves live in tokens.css as [data-preset] blocks (dark + light).
export const PRESETS = [
  { id: 'burgundy', label: 'Noevia Burgundy' },
  { id: 'cobalt', label: 'Midnight Cobalt' },
  { id: 'terracotta', label: 'Warm Terracotta' },
  { id: 'pine', label: 'Forest Pine' },
  { id: 'slate', label: 'Nordic Slate' },
  { id: 'violet', label: 'Obsidian Violet' },
  { id: 'espresso', label: 'Amber Espresso' },
  { id: 'rose', label: 'Rose Quartz' },
  { id: 'graphite', label: 'Mono Graphite' },
  { id: 'matcha', label: 'Matcha Paper' },
] as const;
export type PresetId = (typeof PRESETS)[number]['id'];

export const UI_FONTS = [
  { id: 'inter', label: 'Inter' },
  { id: 'system', label: 'System Sans' },
  { id: 'geometric', label: 'Geometric' },
  { id: 'technical', label: 'Technical' },
] as const;
export const DISPLAY_FONTS = [
  { id: 'fraunces', label: 'Fraunces' },
  { id: 'editorial', label: 'Editorial Serif' },
  { id: 'sans', label: 'Clean Sans' },
] as const;
export const MONO_FONTS = [
  { id: 'jetbrains', label: 'JetBrains Mono' },
  { id: 'system', label: 'System Mono' },
] as const;
export const AMBIENTS = [
  { id: 'off', label: 'Off' },
  { id: 'subtle', label: 'Subtle' },
  { id: 'vivid', label: 'Vivid' },
] as const;
export const RADII = [
  { id: 'sharp', label: 'Sharp' },
  { id: 'default', label: 'Default' },
  { id: 'soft', label: 'Soft' },
] as const;

export type CustomColors = { bg: string; surface: string; text: string; accent: string };
export const CUSTOM_KEYS = ['bg', 'surface', 'text', 'accent'] as const;

export type Appearance = {
  preset: PresetId;
  custom: CustomColors | null; // non-null = Theme Studio colours are active
  fontUi: (typeof UI_FONTS)[number]['id'];
  fontDisplay: (typeof DISPLAY_FONTS)[number]['id'];
  fontMono: (typeof MONO_FONTS)[number]['id'];
  ambient: (typeof AMBIENTS)[number]['id'];
  radius: (typeof RADII)[number]['id'];
  /** Forces the reduced-motion look; off follows the system setting (tokens.css `[data-motion="reduce"]`). */
  reduceMotion: boolean;
  /** Dark mode only: the page background is pure black (OLED) and surfaces step up from it (tokens.css `[data-oled]`). */
  trueBlack: boolean;
};

/** A browser with no saved theme opens dark (owner decision 2026-12-12: dark default, true OLED black). A saved System or Light choice is kept. */
export const DEFAULT_THEME: ThemeChoice = 'dark';

export const DEFAULT_APPEARANCE: Appearance = {
  preset: 'burgundy', custom: null, fontUi: 'inter', fontDisplay: 'fraunces', fontMono: 'jetbrains', ambient: 'subtle', radius: 'default', reduceMotion: false, trueBlack: true,
};

// ---- colour maths (WCAG 2.x), for the contrast badge and the custom light/dark decision ----
const HEX6 = /^#?([0-9a-f]{6})$/i;

export function parseHex(value: string): [number, number, number] | null {
  const m = HEX6.exec(value.trim());
  if (!m) return null;
  const n = parseInt(m[1], 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

export function toHex([r, g, b]: [number, number, number]): string {
  return '#' + [r, g, b].map((v) => Math.round(Math.max(0, Math.min(255, v))).toString(16).padStart(2, '0')).join('');
}

const toLinear = (c: number) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
const fromLinear = (c: number) => (c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055);

function rgbToOklab([r, g, b]: [number, number, number]): [number, number, number] {
  const [R, G, B] = [r, g, b].map((v) => toLinear(v / 255));
  const l = Math.cbrt(0.4122214708 * R + 0.5363325363 * G + 0.0514459929 * B);
  const m = Math.cbrt(0.2119034982 * R + 0.6806995451 * G + 0.1073969566 * B);
  const s = Math.cbrt(0.0883024619 * R + 0.2817188376 * G + 0.6299787005 * B);
  return [
    0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
    1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
    0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
  ];
}

function oklabToRgb([L, a, b]: [number, number, number]): [number, number, number] {
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const lin: [number, number, number] = [
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
  ];
  return lin.map((v) => Math.min(255, Math.max(0, fromLinear(Math.min(1, Math.max(0, v))) * 255))) as [number, number, number];
}

function splitTopLevelCommas(s: string): string[] {
  const out: string[] = [];
  let depth = 0;
  let cur = '';
  for (const ch of s) {
    if (ch === '(') depth += 1;
    else if (ch === ')') depth -= 1;
    if (ch === ',' && depth === 0) { out.push(cur.trim()); cur = ''; } else cur += ch;
  }
  out.push(cur.trim());
  return out;
}

/** A computed colour (`#rrggbb`, `rgb()`, `color(srgb ...)`, `oklab()`, or `color-mix(in oklab, ...)`) as `#rrggbb`, or null. */
export function normalizeColor(value: string, resolveVar?: (name: string) => string, seen: readonly string[] = []): string | null {
  const v = value.trim();
  if (!v) return null;
  if (parseHex(v)) return (v.startsWith('#') ? v : `#${v}`).toLowerCase();

  const rgbMatch = /^rgba?\(\s*([\d.]+)(%?)[,\s]+([\d.]+)(%?)[,\s]+([\d.]+)(%?)/i.exec(v);
  if (rgbMatch) {
    const ch = (raw: string, pct: string) => (pct ? Number(raw) * 2.55 : Number(raw));
    return toHex([ch(rgbMatch[1], rgbMatch[2]), ch(rgbMatch[3], rgbMatch[4]), ch(rgbMatch[5], rgbMatch[6])]);
  }

  const srgbMatch = /^color\(\s*srgb\s+([\d.eE+-]+)(%?)\s+([\d.eE+-]+)(%?)\s+([\d.eE+-]+)(%?)/i.exec(v);
  if (srgbMatch) {
    const ch = (raw: string, pct: string) => (pct ? Number(raw) * 2.55 : Number(raw) * 255);
    return toHex([ch(srgbMatch[1], srgbMatch[2]), ch(srgbMatch[3], srgbMatch[4]), ch(srgbMatch[5], srgbMatch[6])]);
  }

  const oklabMatch = /^oklab\(\s*([\d.eE+-]+)(%?)\s+([\d.eE+-]+)(%?)\s+([\d.eE+-]+)(%?)/i.exec(v);
  if (oklabMatch) {
    const L = oklabMatch[2] ? Number(oklabMatch[1]) / 100 : Number(oklabMatch[1]);
    const a = oklabMatch[4] ? (Number(oklabMatch[3]) / 100) * 0.4 : Number(oklabMatch[3]);
    const b = oklabMatch[6] ? (Number(oklabMatch[5]) / 100) * 0.4 : Number(oklabMatch[5]);
    return toHex(oklabToRgb([L, a, b]));
  }

  const varMatch = /^var\(\s*(--[\w-]+)\s*(?:,\s*(.+))?\)$/s.exec(v);
  if (varMatch && resolveVar && !seen.includes(varMatch[1])) {
    const resolved = resolveVar(varMatch[1]);
    return normalizeColor(resolved || varMatch[2] || '', resolveVar, [...seen, varMatch[1]]);
  }

  const mixMatch = /^color-mix\((.*)\)$/is.exec(v);
  if (mixMatch) {
    const [space, ...stops] = splitTopLevelCommas(mixMatch[1]);
    if (space.toLowerCase() !== 'in oklab' || stops.length !== 2) return null;
    const parsed = stops.map((st) => {
      const pm = /^(.*?)(?:\s+([\d.]+)%)?$/s.exec(st.trim());
      if (!pm) return null;
      const hex = normalizeColor(pm[1], resolveVar, seen);
      const rgb = hex ? parseHex(hex) : null;
      return rgb ? { rgb, pct: pm[2] == null ? null : Number(pm[2]) } : null;
    });
    if (!parsed[0] || !parsed[1]) return null;
    const rawP1 = parsed[0].pct;
    const rawP2 = parsed[1].pct;
    const p1 = rawP1 ?? (rawP2 == null ? 50 : 100 - rawP2);
    const p2 = rawP2 ?? (rawP1 == null ? 50 : 100 - rawP1);
    const sum = p1 + p2;
    if (sum <= 0) return null;
    const [w1, w2] = [p1 / sum, p2 / sum];
    const [lab1, lab2] = [rgbToOklab(parsed[0].rgb), rgbToOklab(parsed[1].rgb)];
    return toHex(oklabToRgb([lab1[0] * w1 + lab2[0] * w2, lab1[1] * w1 + lab2[1] * w2, lab1[2] * w1 + lab2[2] * w2]));
  }

  return null;
}

export function luminance(hex: string): number {
  const rgb = parseHex(hex) ?? [0, 0, 0];
  const c = rgb.map((v) => v / 255).map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
}

export function contrast(a: string, b: string): number {
  const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
}

/** sRGB mix, close enough to the oklab color-mix in tokens.css for a warning. */
export function mix(a: string, b: string, weightA: number): string {
  const [x, y] = [parseHex(a) ?? [0, 0, 0], parseHex(b) ?? [0, 0, 0]];
  return toHex([0, 1, 2].map((i) => x[i] * weightA + y[i] * (1 - weightA)) as [number, number, number]);
}

export type ContrastIssue = { label: string; ratio: number; floor: number };

/** Share of the text colour in each translucent wash (tokens.css: --field 7% dark / 5.5% light, :root[data-custom] --selected 13%, --elevated 10%). */
const WASH = { field: { dark: 0.07, light: 0.055 }, selected: 0.13, elevated: 0.1 } as const;

/**
 * Readability problems with a custom palette (floors from OPUS-DESIGN-SPEC §2). Besides text on the page, every muted-text pair the app really paints
 * is checked, each over the card (--surface) and, where the chip also sits on the page, over the page too; the worst backdrop is the one reported:
 *  - muted text (text-fg-muted) on the card, as in cards, rows, hints and the Engine memory note;
 *  - muted text on the --field wash (outline badges, frame/route chips, #tag chips, pipeline steps, tonal inputs) over the card and over the page;
 *  - muted text on --elevated (table headers in generated UI, the quick-toggle pills);
 *  - the role chip: default Badge text (text-fg) on its --selected wash, over the card (Engine > Live roles).
 */
export function contrastIssues(c: CustomColors): ContrastIssue[] {
  const muted = mix(c.text, c.bg, 0.78);
  const dark = luminance(c.bg) <= 0.4;
  const field = (base: string) => mix(c.text, base, dark ? WASH.field.dark : WASH.field.light);
  const worst = (fg: string, bgs: string[]) => Math.min(...bgs.map((bg) => contrast(fg, bg)));
  const checks: [string, number, number][] = [
    ['Text on background', contrast(c.text, c.bg), 7],
    ['Text on surface', contrast(c.text, c.surface), 4.5],
    ['Muted text', contrast(muted, c.bg), 4.5],
    ['Muted text on surface', contrast(muted, c.surface), 4.5],
    ['Muted text on chip', worst(muted, [field(c.surface), field(c.bg)]), 4.5],
    ['Muted text on raised card', contrast(muted, mix(c.surface, c.text, 1 - WASH.elevated)), 4.5],
    ['Role chip text', contrast(c.text, mix(c.text, c.surface, WASH.selected)), 4.5],
    ['Subtle text', contrast(mix(c.text, c.bg, 0.64), c.bg), 4.5],
    ['Accent on background', contrast(c.accent, c.bg), 3],
  ];
  return checks.map(([label, ratio, floor]) => ({ label, ratio, floor })).filter((i) => i.ratio < i.floor);
}

/** The preset's palette as it resolves now, read from tokens.css through a probe element. */
export function readPresetColors(preset: PresetId, mode: 'light' | 'dark', trueBlack = false): CustomColors | null {
  const probe = document.createElement('div');
  probe.dataset.theme = mode;
  if (preset !== 'burgundy') probe.dataset.preset = preset;
  probe.hidden = true;
  document.body.appendChild(probe);
  const cs = getComputedStyle(probe);
  const resolveVar = (name: string) => cs.getPropertyValue(name);
  const oled = mode === 'dark' && trueBlack;
  const black = toHex([0, 0, 0]);
  const out = Object.fromEntries(CUSTOM_KEYS.map((k) => {
    const raw = oled && k === 'bg'
      ? black
      : oled && k === 'surface'
        ? `color-mix(in oklab, ${black} 80%, var(--text))`
        : cs.getPropertyValue(`--${k}`);
    let hex = normalizeColor(raw, resolveVar);
    if (!hex) {
      probe.style.color = `var(--${k})`;
      hex = normalizeColor(getComputedStyle(probe).color);
      probe.style.removeProperty('color');
    }
    return [k, hex];
  }));
  probe.remove();
  return CUSTOM_KEYS.every((k) => out[k]) ? (out as CustomColors) : null;
}

/**
 * What a Theme Studio palette puts on :root: the page mode, whether true black applies, the dark/light text on the accent, and the inline custom
 * properties (null = not set, so tokens.css decides). Besides the four picked colours it carries the Engine Live bar tones (src/v2/lib/seg-tones.ts):
 * a mix of arbitrary picks cannot be promised 3:1 by CSS, so they are worked out here. Pure, so tests/client/v2-engine-seg-contrast.test.cjs applies a
 * battery of palettes through the same path the shell uses.
 */
export function customRootState(custom: CustomColors, trueBlack: boolean) {
  const mode: 'light' | 'dark' = luminance(custom.bg) > 0.4 ? 'light' : 'dark';
  const oled = trueBlack && mode === 'dark';
  const accentFg: 'dark' | 'light' = contrast(toHex([17, 17, 17]), custom.accent) >= contrast(toHex([255, 255, 255]), custom.accent) ? 'dark' : 'light';
  const tones = segTones({ surface: custom.surface, text: custom.text, accent: custom.accent, dark: mode === 'dark', trueBlack: oled });
  const devices = segDeviceTones({ surface: custom.surface, text: custom.text, accent: custom.accent, dark: mode === 'dark', trueBlack: oled });
  const vars: Record<string, string | null> = {
    // True black takes the page and surface colours from tokens.css, so the picked bg/surface are not set inline.
    '--bg': oled ? null : custom.bg, '--surface': oled ? null : custom.surface, '--text': custom.text, '--accent': custom.accent,
    '--seg-model': tones?.model ?? null, '--seg-kv': tones?.kv ?? null, '--seg-track': tones?.track ?? null,
    '--seg-dev-3': devices?.[0] ?? null, '--seg-dev-4': devices?.[1] ?? null, '--seg-dev-5': devices?.[2] ?? null, '--seg-dev-6': devices?.[3] ?? null,
  };
  return { mode, oled, accentFg, vars };
}
const SEG_KEYS = ['--seg-model', '--seg-kv', '--seg-track', '--seg-dev-3', '--seg-dev-4', '--seg-dev-5', '--seg-dev-6'] as const;

const resolveMode = (choice: ThemeChoice, prefersLight: boolean): 'light' | 'dark' =>
  choice === 'system' ? (prefersLight ? 'light' : 'dark') : choice;

/**
 * A saved appearance merged over the defaults. True black is the default, but an appearance saved before it was
 * (no boolean `trueBlack`) that carries custom colours keeps its own background. public/v2-boot.js applies the same rule.
 */
export function resolveAppearance(stored: Partial<Appearance> | null | undefined): Appearance {
  const saved: Partial<Appearance> = stored && typeof stored === 'object' ? stored : {};
  const merged = { ...DEFAULT_APPEARANCE, ...saved };
  if (typeof saved.trueBlack !== 'boolean') merged.trueBlack = !saved.custom;
  return merged;
}

/** Theme mode + appearance, applied as attributes and custom properties on :root (live, no reload). */
export function useTheme(modOverrides: ThemeModTokens | null = null): {
  theme: ThemeChoice; setTheme: (t: ThemeChoice) => void;
  appearance: Appearance; setAppearance: (a: Appearance) => void; mode: 'light' | 'dark';
} {
  const [theme, setTheme] = usePref<ThemeChoice>('theme', DEFAULT_THEME);
  const [stored, setAppearance] = usePref<Appearance>('appearance', DEFAULT_APPEARANCE);
  const appearance = resolveAppearance(stored);
  const prefersLight = typeof window !== 'undefined' && window.matchMedia('(prefers-color-scheme: light)').matches;
  const { custom } = appearance;
  const mode = custom ? (luminance(custom.bg) > 0.4 ? 'light' : 'dark') : resolveMode(theme, prefersLight);

  useEffect(() => {
    const root = document.documentElement;
    const mql = window.matchMedia('(prefers-color-scheme: light)');
    const apply = () => {
      const ds = root.dataset;
      const state = custom ? customRootState(custom, appearance.trueBlack) : null;
      const resolved = state ? state.mode : resolveMode(theme, mql.matches);
      const oled = appearance.trueBlack && resolved === 'dark';
      if (oled) ds.oled = 'on'; else delete ds.oled;
      if (state) {
        ds.theme = state.mode;
        ds.custom = 'on';
        ds.accentFg = state.accentFg;
        delete ds.preset;
        for (const [k, v] of Object.entries(state.vars)) if (v === null) root.style.removeProperty(k); else root.style.setProperty(k, v);
      } else {
        ds.theme = resolveMode(theme, mql.matches);
        delete ds.custom;
        delete ds.accentFg;
        if (appearance.preset === 'burgundy') delete ds.preset; else ds.preset = appearance.preset;
        for (const k of CUSTOM_KEYS) root.style.removeProperty(`--${k}`);
        for (const k of SEG_KEYS) root.style.removeProperty(k);
      }
      ds.fontUi = appearance.fontUi;
      ds.fontDisplay = appearance.fontDisplay;
      ds.fontMono = appearance.fontMono;
      ds.ambient = appearance.ambient;
      ds.radius = appearance.radius;
      if (appearance.reduceMotion) ds.motion = 'reduce'; else delete ds.motion;
      root.style.removeProperty('--accent-fg');
      if (modOverrides) {
        if (modOverrides.bg) root.style.setProperty('--bg', modOverrides.bg);
        if (modOverrides.surface) root.style.setProperty('--surface', modOverrides.surface);
        if (modOverrides.text) root.style.setProperty('--text', modOverrides.text);
        if (modOverrides.accent) {
          root.style.setProperty('--accent', modOverrides.accent);
          const fg = contrast(toHex([17, 17, 17]), modOverrides.accent) >= contrast(toHex([255, 255, 255]), modOverrides.accent)
            ? toHex([17, 17, 17])
            : toHex([255, 255, 255]);
          root.style.setProperty('--accent-fg', fg);
        }
        if (modOverrides.radius) ds.radius = modOverrides.radius;
        if (modOverrides.fontUi) ds.fontUi = modOverrides.fontUi;
        if (modOverrides.fontDisplay) ds.fontDisplay = modOverrides.fontDisplay;
        if (modOverrides.fontMono) ds.fontMono = modOverrides.fontMono;
      }
      // The browser's own chrome (address bar, an installed app's title bar) follows the page background, not only the device setting.
      const chrome = normalizeColor(getComputedStyle(root).getPropertyValue('--bg'));
      if (chrome) document.querySelectorAll('meta[name="theme-color"]').forEach((m) => m.setAttribute('content', chrome));
    };
    apply();
    mql.addEventListener('change', apply);
    return () => mql.removeEventListener('change', apply);
  }, [theme, custom, appearance.preset, appearance.fontUi, appearance.fontDisplay, appearance.fontMono, appearance.ambient, appearance.radius, appearance.reduceMotion, appearance.trueBlack, modOverrides]);

  return { theme, setTheme, appearance, setAppearance, mode };
}
