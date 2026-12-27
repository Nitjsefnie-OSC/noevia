import { useEffect, useMemo, useState } from 'react';
import { usePref } from '../lib/persist';
import { segDeviceTones, segTones } from '../lib/seg-tones';
import { ownBarStrength, ownFloatStrength, ownGlassStrength } from '../lib/own-glass';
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
  { id: 'espresso', label: 'Dark Espresso' },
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
/** One choice for all three roles. "classic" is the app as it was; "mix" is what somebody had put together by hand before there were sets, kept until they pick one. */
export const FONT_SETS = {
  soft: { ui: 'onest', display: 'kodchasan', mono: 'suse' },
  onest: { ui: 'onest', display: 'plain', mono: 'suse' },
  suse: { ui: 'suse', display: 'plain', mono: 'suse' },
  classic: { ui: 'inter', display: 'fraunces', mono: 'jetbrains' },
  mix: null,
} as const;
export type FontSet = keyof typeof FONT_SETS;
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

/** Settings > Transparency: how much of what is behind comes through. An extra on top of a solid page, so Off unless it was chosen. */
export const TRANSPARENCIES = ['off', 'little', 'more'] as const;
export type Transparency = (typeof TRANSPARENCIES)[number];

export type CustomColors = { bg: string; surface: string; text: string; accent: string;
  /** The ones the person picked; the rest are the theme's and follow it (followTheme). Without it (saved before Dec 24, 2026) all four count as picked. */
  own?: readonly ColorKey[] };
export const CUSTOM_KEYS = ['bg', 'surface', 'text', 'accent'] as const;
export type ColorKey = (typeof CUSTOM_KEYS)[number];

export type Appearance = {
  preset: PresetId;
  custom: CustomColors | null; // non-null = Theme Studio colours are active
  /** Soft unless somebody chose fonts of their own before there were sets (public/v2-boot.js has the same rule). */
  font: FontSet;
  fontUi: (typeof UI_FONTS)[number]['id'];
  fontDisplay: (typeof DISPLAY_FONTS)[number]['id'];
  fontMono: (typeof MONO_FONTS)[number]['id'];
  ambient: (typeof AMBIENTS)[number]['id'];
  /** How much shows through sheets and Settings. */
  glass: 'off' | 'little' | 'more';
  radius: (typeof RADII)[number]['id'];
  /** Forces the reduced-motion look; off follows the system setting (tokens.css `[data-motion="reduce"]`). */
  reduceMotion: boolean;
  /** Dark mode only: the page background is pure black (OLED) and surfaces step up from it (tokens.css `[data-oled]`). */
  trueBlack: boolean;
};

/** A browser with no saved theme opens dark (owner decision 2026-12-12: dark default, true OLED black). A saved System or Light choice is kept. */
export const DEFAULT_THEME: ThemeChoice = 'dark';

export const DEFAULT_APPEARANCE: Appearance = {
  preset: 'burgundy', custom: null, font: 'soft', fontUi: 'inter', fontDisplay: 'fraunces', fontMono: 'jetbrains', ambient: 'subtle', glass: 'off', radius: 'default', reduceMotion: false, trueBlack: true,
};

// ---- colour maths (WCAG 2.x), for the contrast badge and the custom light/dark decision ----
const HEX6 = /^#?([0-9a-f]{6})$/i;
const SHORT_HEX = /^#([0-9a-f]{3,4}|[0-9a-f]{8})$/i;

export function parseHex(value: string): [number, number, number] | null {
  const m = HEX6.exec(value.trim());
  if (!m) return null;
  const n = parseInt(m[1], 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

export function toHex([r, g, b]: [number, number, number]): string | null {
  if (!Number.isFinite(r) || !Number.isFinite(g) || !Number.isFinite(b)) return null;
  return '#' + [r, g, b].map((v) => Math.round(Math.max(0, Math.min(255, v))).toString(16).padStart(2, '0')).join('');
}

const BLACK_HEX = toHex([0, 0, 0])!;
const DARK_FG_HEX = toHex([17, 17, 17])!;
const LIGHT_FG_HEX = toHex([255, 255, 255])!;

const toLinear = (c: number) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
const fromLinear = (c: number) => (c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055);

export function rgbToOklab([r, g, b]: [number, number, number]): [number, number, number] {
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

export function oklabToRgb([L, a, b]: [number, number, number]): [number, number, number] {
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

const CSS_NUM = '([+-]?(?:\\d+\\.?\\d*|\\.\\d+)(?:e[+-]?\\d+)?)';
const RGB_COMMA_RE = new RegExp(`^rgba?\\(\\s*${CSS_NUM}(%?)\\s*,\\s*${CSS_NUM}(%?)\\s*,\\s*${CSS_NUM}(%?)(?:\\s*,\\s*${CSS_NUM}(%?))?\\s*\\)$`, 'i');
const RGB_SPACE_RE = new RegExp(`^rgba?\\(\\s*${CSS_NUM}(%?)\\s+${CSS_NUM}(%?)\\s+${CSS_NUM}(%?)(?:\\s*\\/\\s*${CSS_NUM}(%?))?\\s*\\)$`, 'i');
const SRGB_RE = new RegExp(`^color\\(\\s*srgb\\s+${CSS_NUM}(%?)\\s+${CSS_NUM}(%?)\\s+${CSS_NUM}(%?)(?:\\s*\\/\\s*${CSS_NUM}(%?))?\\s*\\)$`, 'i');
const OKLAB_RE = new RegExp(`^oklab\\(\\s*${CSS_NUM}(%?)\\s+${CSS_NUM}(%?)\\s+${CSS_NUM}(%?)(?:\\s*\\/\\s*${CSS_NUM}(%?))?\\s*\\)$`, 'i');
const MIX_PCT_FIRST_RE = new RegExp(`^${CSS_NUM}%\\s+(.+)$`, 's');
const MIX_PCT_LAST_RE = new RegExp(`^(.+?)\\s+${CSS_NUM}%$`, 's');

function parseAlpha(raw: string | undefined, pct: string | undefined): number | null {
  if (raw == null) return 1;
  const n = Number(raw);
  if (!Number.isFinite(n)) return null;
  const a = pct ? n / 100 : n;
  return Math.max(0, Math.min(1, a));
}

function parseColorRgba(
  value: string,
  resolveVar?: (name: string) => string,
  seen: readonly string[] = [],
): { rgb: [number, number, number]; alpha: number } | null {
  const v = value.trim();
  if (!v) return null;
  if (v.toLowerCase() === 'transparent') return { rgb: [0, 0, 0], alpha: 0 };
  const parsedHex = parseHex(v);
  if (parsedHex) return { rgb: parsedHex, alpha: 1 };
  // The build writes a colour as short as it can (`#000000` becomes `#000`), so a computed value may have three digits, or carry its alpha as a digit.
  const short = SHORT_HEX.exec(v);
  if (short) {
    const digits = short[1].length === 8 ? short[1] : [...short[1]].map((d) => d + d).join('');
    const rgb = parseHex(digits.slice(0, 6));
    return rgb && { rgb, alpha: digits.length === 8 ? parseInt(digits.slice(6), 16) / 255 : 1 };
  }

  const rgbMatch = RGB_COMMA_RE.exec(v) ?? RGB_SPACE_RE.exec(v);
  if (rgbMatch) {
    const ch = (raw: string, pct: string) => (pct ? Number(raw) * 2.55 : Number(raw));
    const rgb: [number, number, number] = [ch(rgbMatch[1], rgbMatch[2]), ch(rgbMatch[3], rgbMatch[4]), ch(rgbMatch[5], rgbMatch[6])];
    const alpha = parseAlpha(rgbMatch[7], rgbMatch[8]);
    if (alpha === null || !rgb.every(Number.isFinite)) return null;
    return { rgb, alpha };
  }

  const srgbMatch = SRGB_RE.exec(v);
  if (srgbMatch) {
    const ch = (raw: string, pct: string) => (pct ? Number(raw) * 2.55 : Number(raw) * 255);
    const rgb: [number, number, number] = [ch(srgbMatch[1], srgbMatch[2]), ch(srgbMatch[3], srgbMatch[4]), ch(srgbMatch[5], srgbMatch[6])];
    const alpha = parseAlpha(srgbMatch[7], srgbMatch[8]);
    if (alpha === null || !rgb.every(Number.isFinite)) return null;
    return { rgb, alpha };
  }

  const oklabMatch = OKLAB_RE.exec(v);
  if (oklabMatch) {
    const L = oklabMatch[2] ? Number(oklabMatch[1]) / 100 : Number(oklabMatch[1]);
    const a = oklabMatch[4] ? (Number(oklabMatch[3]) / 100) * 0.4 : Number(oklabMatch[3]);
    const b = oklabMatch[6] ? (Number(oklabMatch[5]) / 100) * 0.4 : Number(oklabMatch[5]);
    const alpha = parseAlpha(oklabMatch[7], oklabMatch[8]);
    if (alpha === null || !Number.isFinite(L) || !Number.isFinite(a) || !Number.isFinite(b)) return null;
    return { rgb: oklabToRgb([L, a, b]), alpha };
  }

  const varMatch = /^var\(\s*(--[\w-]+)\s*(?:,\s*(.+))?\)$/s.exec(v);
  if (varMatch) {
    const name = varMatch[1];
    const fallback = varMatch[2] ?? '';
    if (seen.includes(name)) return null;
    const resolved = resolveVar ? resolveVar(name).trim() : '';
    if (resolved) return parseColorRgba(resolved, resolveVar, [...seen, name]);
    return fallback ? parseColorRgba(fallback, resolveVar, [...seen, name]) : null;
  }

  const mixMatch = /^color-mix\((.*)\)$/is.exec(v);
  if (mixMatch) {
    const [space, ...stops] = splitTopLevelCommas(mixMatch[1]);
    if (space.toLowerCase() !== 'in oklab' || stops.length !== 2) return null;
    const parsed = stops.map((st) => {
      const s = st.trim();
      let colorRaw = s;
      let pct: number | null = null;
      const first = MIX_PCT_FIRST_RE.exec(s);
      const last = !first ? MIX_PCT_LAST_RE.exec(s) : null;
      if (first) {
        pct = Number(first[1]);
        colorRaw = first[2];
      } else if (last) {
        colorRaw = last[1];
        pct = Number(last[2]);
      }
      if (pct !== null && (!Number.isFinite(pct) || pct < 0 || pct > 100)) return null;
      const col = parseColorRgba(colorRaw, resolveVar, seen);
      return col ? { ...col, pct } : null;
    });
    if (!parsed[0] || !parsed[1]) return null;
    const rawP1 = parsed[0].pct;
    const rawP2 = parsed[1].pct;
    const p1 = rawP1 ?? (rawP2 == null ? 50 : 100 - rawP2);
    const p2 = rawP2 ?? (rawP1 == null ? 50 : 100 - rawP1);
    const sum = p1 + p2;
    if (!Number.isFinite(sum) || sum <= 0) return null;
    const alphaMultiplier = sum < 100 ? sum / 100 : 1;
    const [w1, w2] = [p1 / sum, p2 / sum];
    const a1 = parsed[0].alpha * w1;
    const a2 = parsed[1].alpha * w2;
    const premulAlpha = a1 + a2;
    const finalAlpha = premulAlpha * alphaMultiplier;
    if (finalAlpha <= 0) return { rgb: [0, 0, 0], alpha: 0 };
    const [lab1, lab2] = [rgbToOklab(parsed[0].rgb), rgbToOklab(parsed[1].rgb)];
    const [k1, k2] = [a1 / premulAlpha, a2 / premulAlpha];
    return {
      rgb: oklabToRgb([lab1[0] * k1 + lab2[0] * k2, lab1[1] * k1 + lab2[1] * k2, lab1[2] * k1 + lab2[2] * k2]),
      alpha: finalAlpha,
    };
  }

  return null;
}

/** A computed colour (`#rrggbb`, `rgb()`, `color(srgb ...)`, `oklab()`, or `color-mix(in oklab, ...)`) as `#rrggbb`, or null. */
export function normalizeColor(value: string, resolveVar?: (name: string) => string, seen: readonly string[] = []): string | null {
  const parsed = parseColorRgba(value, resolveVar, seen);
  if (!parsed || parsed.alpha <= 0) return null;
  return toHex(parsed.rgb);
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
  return toHex([0, 1, 2].map((i) => x[i] * weightA + y[i] * (1 - weightA)) as [number, number, number]) ?? BLACK_HEX;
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

/** Where fresh ink starts under colours nobody has measured (a person's own, a change's accent): as much of the accent as stays 4.5:1 on the page and on the cards,
 *  at most half; the text colour itself where there is no room. The steps down to the text colour lie between the two, so they are readable as well. */
export function inkTone(c: CustomColors): string {
  for (let share = 50; share > 0; share -= 5) {
    const tone = mix(c.accent, c.text, share / 100);
    if (contrast(tone, c.bg) >= 4.6 && contrast(tone, c.surface) >= 4.6) return tone;
  }
  return c.text;
}

/** The four colours on the page right now, mods and the person's own theme included, or null when one cannot be read. */
export function readScreenColors(): CustomColors | null {
  const cs = getComputedStyle(document.documentElement);
  const out = CUSTOM_KEYS.map((k) => [k, normalizeColor(cs.getPropertyValue(`--${k}`).trim(), (name) => cs.getPropertyValue(name))] as const);
  return out.every(([, hex]) => hex) ? (Object.fromEntries(out) as unknown as CustomColors) : null;
}

/** The preset's palette as it resolves now, read from tokens.css through a probe element. */
export function readPresetColors(preset: PresetId, mode: 'light' | 'dark', trueBlack = false): CustomColors | null {
  const probe = document.createElement('div');
  probe.dataset.theme = mode;
  probe.dataset.preset = preset;
  if (mode === 'dark' && trueBlack) probe.dataset.black = '';
  probe.hidden = true;
  document.body.appendChild(probe);
  const cs = getComputedStyle(probe);
  const resolveVar = (name: string) => cs.getPropertyValue(name);
  const oled = mode === 'dark' && trueBlack;
  const out = Object.fromEntries(CUSTOM_KEYS.map((k) => {
    const raw = oled && k === 'bg' ? BLACK_HEX : cs.getPropertyValue(`--${k}`);
    const trimmed = raw.trim();
    let hex = trimmed ? normalizeColor(trimmed, resolveVar) : null;
    if (!hex && trimmed && trimmed.toLowerCase() !== 'transparent') {
      // backgroundColor does not inherit from ancestors (defaults to rgba(0, 0, 0, 0)), so unset/transparent tokens yield null.
      probe.style.removeProperty('background-color');
      probe.style.backgroundColor = trimmed;
      hex = normalizeColor(getComputedStyle(probe).backgroundColor);
      probe.style.removeProperty('background-color');
    }
    return [k, hex];
  }));
  probe.remove();
  return CUSTOM_KEYS.every((k) => out[k]) ? (out as unknown as CustomColors) : null;
}

/** Whether a page of this colour is a light one. */
export const isLightPage = (bg: string): boolean => luminance(bg) > 0.4;
/**
 * What a Theme Studio palette puts on :root: the page mode, whether true black applies, the dark/light text on the accent, and the inline custom
 * properties (null = not set, so tokens.css decides). Besides the four picked colours it carries the Engine Live bar tones (src/v2/lib/seg-tones.ts):
 * a mix of arbitrary picks cannot be promised 3:1 by CSS, so they are worked out here. Pure, so tests/client/v2-engine-seg-contrast.test.cjs applies a
 * battery of palettes through the same path the shell uses.
 */
export function customRootState(custom: CustomColors, trueBlack: boolean) {
  const mode: 'light' | 'dark' = isLightPage(custom.bg) ? 'light' : 'dark';
  const oled = trueBlack && mode === 'dark';
  // A card colour somebody picked shows on true black too; only the page is black by itself.
  const ownCards = oled && custom.own?.includes('surface') === true;
  const accentFg: 'dark' | 'light' = contrast(DARK_FG_HEX, custom.accent) >= contrast(LIGHT_FG_HEX, custom.accent) ? 'dark' : 'light';
  const tones = segTones({ surface: custom.surface, text: custom.text, accent: custom.accent, dark: mode === 'dark', trueBlack: oled });
  const devices = segDeviceTones({ surface: custom.surface, text: custom.text, accent: custom.accent, dark: mode === 'dark', trueBlack: oled });
  const vars: Record<string, string | null> = {
    // True black takes the page and surface colours from tokens.css, so the picked bg/surface are not set inline.
    '--bg': oled ? null : custom.bg, '--surface': oled && !ownCards ? null : custom.surface, '--text': custom.text, '--accent': custom.accent,
    '--seg-model': tones?.model ?? null, '--seg-kv': tones?.kv ?? null, '--seg-track': tones?.track ?? null,
    '--seg-dev-3': devices?.[0] ?? null, '--seg-dev-4': devices?.[1] ?? null, '--seg-dev-5': devices?.[2] ?? null, '--seg-dev-6': devices?.[3] ?? null,
    '--ink-fresh': inkTone(oled ? { ...custom, bg: BLACK_HEX, surface: ownCards ? custom.surface : normalizeColor(`color-mix(in oklab, ${BLACK_HEX} 80%, ${custom.text})`) ?? custom.surface } : custom),
  };
  return { mode, oled, ownCards, accentFg, vars };
}
const GLASS_KEYS = ['--glass-strength', '--see-strength', '--see-float'] as const;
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
  if (typeof saved.font !== 'string' || !Object.hasOwn(FONT_SETS, saved.font)) {
    merged.font = (['fontUi', 'fontDisplay', 'fontMono'] as const).every((k) => merged[k] === DEFAULT_APPEARANCE[k]) ? 'soft' : 'mix';
  }
  return merged;
}

/** A Theme Studio palette as it is drawn: true black takes the page and the cards of a dark one from tokens.css (`[data-oled]`). */
export function studioOnScreen(custom: CustomColors, trueBlack: boolean): CustomColors {
  const { oled, ownCards } = customRootState(custom, trueBlack);
  if (!oled) return custom;
  if (ownCards) return { ...custom, bg: BLACK_HEX };
  return { ...custom, bg: BLACK_HEX, surface: normalizeColor(`color-mix(in oklab, ${BLACK_HEX} 80%, ${custom.text})`) ?? custom.surface };
}

const same = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();
/**
 * Own colours with everything that was not picked taken from the theme as it is now: its own dark or light, never the black of True black. Changing only the accent once
 * stored the black on screen as an own page colour as well, and True black could not be switched off any more. Such a palette is known by its page of exactly black beside
 * colours of which some still are the theme's and some are not: the ones that are not were picked. Where none is the theme's it cannot be told, and it stays.
 */
export function followTheme(custom: CustomColors | null, preset: PresetId, mode: 'light' | 'dark'): CustomColors | null {
  if (!custom) return null;
  let own = custom.own;
  if (!own && same(custom.bg, BLACK_HEX)) {
    const was = readPresetColors(preset, 'dark', true);
    const picked = was ? (['surface', 'text', 'accent'] as const).filter((k) => !same(custom[k], was[k])) : [];
    if (picked.length === 1 || picked.length === 2) own = picked;
  }
  if (!own) return custom;
  const theme = readPresetColors(preset, own.includes('bg') ? (isLightPage(custom.bg) ? 'light' : 'dark') : mode);
  return theme && { ...theme, ...Object.fromEntries(own.map((k) => [k, custom[k]])), own: [...own] } || custom;
}

/** The page's four colours with a mod's over them, or null when the mod leaves the page, the cards and the text alone (or a colour is not known). */
export function moddedColors(mod: ThemeModTokens, base: CustomColors | null): CustomColors | null {
  if (!mod.bg && !mod.surface && !mod.text) return null;
  const out = CUSTOM_KEYS.map((k) => [k, mod[k] ?? base?.[k]] as const);
  return out.every(([, v]) => v) ? (Object.fromEntries(out) as unknown as CustomColors) : null;
}

/** What makes a theme: the preset, or the person's own colours. Fonts, corners, glow, motion and true black are settings of their own.
 *  `modColors` are the colours a change of yours (a mod) had set over it. */
export type Look = Pick<Appearance, 'preset' | 'custom'> & { modColors?: ThemeModTokens };

const MOD_COLORS = ['bg', 'surface', 'text', 'accent'] as const;
/** While looking at a theme (holding one, Compare) you see that theme: a mod keeps its fonts and corners, its colours only where they belonged to the look. */
export function overridesWhileLooking(mod: ThemeModTokens | null, look: Look): ThemeModTokens | null {
  const out: ThemeModTokens = { ...mod };
  for (const k of MOD_COLORS) delete out[k];
  Object.assign(out, look.modColors);
  return Object.keys(out).length ? out : null;
}

/** Theme mode + appearance, applied as attributes and custom properties on :root (live, no reload). */
export function useTheme(savedMods: ThemeModTokens | null = null): {
  theme: ThemeChoice; setTheme: (t: ThemeChoice) => void;
  appearance: Appearance; setAppearance: (a: Appearance) => void; mode: 'light' | 'dark';
  /** Shows another theme over the saved settings without saving it (holding a theme, Compare); null shows the saved one again. */
  peek: (look: Look | null) => void;
  /** Colours on screen that nobody has measured (the person's own, or a change that sets the page): whether the glass works with them. null with a theme. */
  ownGlass: 'works' | 'solid' | null;
} {
  const [theme, setTheme] = usePref<ThemeChoice>('theme', DEFAULT_THEME);
  const [stored, setAppearance] = usePref<Appearance>('appearance', DEFAULT_APPEARANCE);
  const loaded = resolveAppearance(stored);
  const prefersLight = typeof window !== 'undefined' && window.matchMedia('(prefers-color-scheme: light)').matches;
  const themeMode = resolveMode(theme, prefersLight);
  const own = useMemo(() => followTheme(loaded.custom, loaded.preset, themeMode), [stored, themeMode]);
  const saved = { ...loaded, custom: own };
  const [peeked, peek] = useState<Look | null>(null);
  const [ownGlass, setOwnGlass] = useState<'works' | 'solid' | null>(null);
  const appearance = peeked ? { ...saved, ...peeked } : saved; // every other setting stays live while looking
  const modOverrides = useMemo(() => (peeked ? overridesWhileLooking(savedMods, peeked) : savedMods), [peeked, savedMods]);
  const { custom } = appearance;
  const mode = saved.custom ? (isLightPage(saved.custom.bg) ? 'light' : 'dark') : themeMode;

  useEffect(() => {
    const root = document.documentElement;
    const mql = window.matchMedia('(prefers-color-scheme: light)');
    const apply = () => {
      const ds = root.dataset;
      const custom = followTheme(appearance.custom, appearance.preset, resolveMode(theme, mql.matches)); // the device may have turned light or dark since
      // A mod that changes the page, the cards or the text is a palette of its own: light or dark, the quiet greys, the lines and the warnings follow
      // it, as they do for the person's own colours. Otherwise a light look on the dark theme would keep the dark theme's light greys.
      const modded = modOverrides && moddedColors(modOverrides, custom ? studioOnScreen(custom, appearance.trueBlack) : readPresetColors(appearance.preset, resolveMode(theme, mql.matches), appearance.trueBlack));
      const state = modded ? customRootState(modded, false) : custom ? customRootState(custom, appearance.trueBlack) : null;
      const resolved = state ? state.mode : resolveMode(theme, mql.matches);
      const oled = !modded && appearance.trueBlack && resolved === 'dark';
      if (oled) ds.oled = 'on'; else delete ds.oled;
      if (state) {
        ds.theme = state.mode;
        ds.custom = 'on';
        ds.accentFg = state.accentFg;
        if (state.ownCards) ds.ownCards = 'on'; else delete ds.ownCards;
        delete ds.preset;
        for (const [k, v] of Object.entries(state.vars)) if (v === null) root.style.removeProperty(k); else root.style.setProperty(k, v);
        const dark = state.mode === 'dark';
        const colours = modded ?? studioOnScreen(custom!, appearance.trueBlack);
        const cs = getComputedStyle(root);
        const signal = (k: string) => normalizeColor(cs.getPropertyValue(`--${k}`), (n) => cs.getPropertyValue(n)) ?? colours.text;
        const choice = appearance.glass === 'more' ? 'more' : 'little'; const signals = { danger: signal('danger'), warning: signal('warning'), success: signal('success') };
        const strength = ownGlassStrength(colours, dark, choice, signals);
        const bars = strength === null ? null : ownBarStrength(colours, dark, choice, signals);
        const floats = bars === null ? null : ownFloatStrength(colours, dark, choice, signals);
        if (strength === null || bars === null || floats === null) { delete ds.ownGlass; for (const k of GLASS_KEYS) root.style.removeProperty(k); }
        else { ds.ownGlass = 'on'; root.style.setProperty('--glass-strength', `${strength}%`); root.style.setProperty('--see-strength', `${bars}%`); root.style.setProperty('--see-float', `${floats}%`); }
        setOwnGlass(strength === null || bars === null || floats === null ? 'solid' : 'works');
      } else {
        ds.theme = resolveMode(theme, mql.matches);
        delete ds.custom;
        delete ds.accentFg;
        delete ds.ownCards;
        if (appearance.preset === 'burgundy') delete ds.preset; else ds.preset = appearance.preset;
        for (const k of CUSTOM_KEYS) root.style.removeProperty(`--${k}`);
        for (const k of SEG_KEYS) root.style.removeProperty(k);
        root.style.removeProperty('--ink-fresh');
        delete ds.ownGlass;
        for (const k of GLASS_KEYS) root.style.removeProperty(k);
        setOwnGlass(null);
      }
      const set = FONT_SETS[appearance.font];
      ds.fontUi = set?.ui ?? appearance.fontUi;
      ds.fontDisplay = set?.display ?? appearance.fontDisplay;
      ds.fontMono = set?.mono ?? appearance.fontMono;
      ds.ambient = appearance.ambient;
      ds.transparency = TRANSPARENCIES.includes(appearance.glass) ? appearance.glass : DEFAULT_APPEARANCE.glass;
      ds.radius = appearance.radius;
      if (appearance.reduceMotion) ds.motion = 'reduce'; else delete ds.motion;
      root.style.removeProperty('--accent-fg');
      // The glow is the theme's own colour: behind a Send in another colour it would only look like a stain.
      if (modOverrides?.accent) root.style.setProperty('--send-glow', 'transparent'); else root.style.removeProperty('--send-glow');
      if (modOverrides) {
        if (modOverrides.bg) root.style.setProperty('--bg', modOverrides.bg);
        if (modOverrides.surface) root.style.setProperty('--surface', modOverrides.surface);
        if (modOverrides.text) root.style.setProperty('--text', modOverrides.text);
        if (modOverrides.accent) {
          root.style.setProperty('--accent', modOverrides.accent);
          const fg = contrast(DARK_FG_HEX, modOverrides.accent) >= contrast(LIGHT_FG_HEX, modOverrides.accent)
            ? DARK_FG_HEX
            : LIGHT_FG_HEX;
          root.style.setProperty('--accent-fg', fg);
          const now = readScreenColors();
          if (now) root.style.setProperty('--ink-fresh', inkTone(now));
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
  }, [theme, custom, appearance.preset, appearance.font, appearance.fontUi, appearance.fontDisplay, appearance.fontMono, appearance.ambient, appearance.glass, appearance.radius, appearance.reduceMotion, appearance.trueBlack, modOverrides]);

  return { theme, setTheme, appearance: saved, setAppearance, mode, peek, ownGlass };
}
