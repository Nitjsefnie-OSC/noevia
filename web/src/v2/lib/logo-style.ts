import { useSyncExternalStore } from 'react';
import { contrast, luminance, mix, normalizeColor, oklabToRgb, parseHex, readScreenColors, rgbToOklab, toHex } from '../shell/theme';
import { readPref, writePref } from './persist';

/** The logo's styles. Each is a folder of files (src/v2/assets/logo/README.md); public/v2-boot.js has the same list. */
export const LOGO_STYLES = ['planet', 'phases'] as const;
export type LogoStyle = (typeof LOGO_STYLES)[number];
export const DEFAULT_LOGO: LogoStyle = 'planet';
/** The sizes a style is drawn for, in px, and from which width on each one is taken. */
export const LOGO_SIZES = [['48', 40], ['32', 28], ['24', 20], ['16', 0]] as const;

const FILES = import.meta.glob('../assets/logo/*/*.svg', { query: '?raw', import: 'default', eager: true });

/** The drawing for a width, as SVG text. Its colours are `--logo-body` and `--logo-ring`. */
export function logoDrawing(style: LogoStyle, width: number): string {
  const size = LOGO_SIZES.find(([, from]) => width >= from)?.[0] ?? '16';
  return FILES[`../assets/logo/${style}/${size}.svg`];
}

const known = (value: unknown): LogoStyle => LOGO_STYLES.find((s) => s === value) ?? DEFAULT_LOGO;
const listeners = new Set<() => void>();

/** The colour, or the nearest tone of the same colour that stands out from every ground at least 3:1: only the lightness moves (OKLCH), step by step both ways. */
export function visibleTone(colour: string, grounds: readonly string[]): string {
  const stands = (tone: string) => grounds.every((ground) => contrast(tone, ground) >= 3);
  const [lightness, a, b] = rgbToOklab(parseHex(colour) ?? [0, 0, 0]);
  for (let step = 0; step < 250; step += 1) for (const way of [1, -1]) {
    const tone = step === 0 ? colour : toHex(oklabToRgb([lightness + way * step * 0.004, a, b]));
    if (tone && stands(tone)) return tone;
  }
  return colour;
}

// About what a browser's own tab looks like, dark and light: the tab doesn't follow the page.
const TABS = { dark: toHex([53, 54, 58])!, light: toHex([255, 255, 255])! };

/** The tab icon: the smallest drawing with the page's colours written into it, each made to stand out on a dark and on a light tab. */
export function tabIcon(style: LogoStyle, c: { bg: string; text: string; ring: string }): string {
  const [dim, bright] = [c.bg, c.text].sort((x, y) => luminance(x) - luminance(y));
  const colours = (body: string, tab: string) => `svg{--logo-body:${body};--logo-ring:${visibleTone(c.ring, [tab])}}`;
  return logoDrawing(style, 16).replace('>', `><style>${colours(dim, TABS.light)}@media (prefers-color-scheme:dark){${colours(bright, TABS.dark)}}</style>`);
}

/** Puts the page's colours into the logo. A theme's ring is in tokens.css. An accent of the person's own or a mod's (set on the page itself) may be too weak
 *  on the page, a card or a raised card: the ring then gets the nearest tone that isn't. The tab icon follows. */
function paintLogo(doc: Document): void {
  const colours = readScreenColors();
  if (!colours) return;
  const { style, dataset } = doc.documentElement;
  if (style.getPropertyValue('--accent')) {
    const ring = visibleTone(colours.accent, [colours.bg, colours.surface, mix(colours.surface, colours.text, 0.9)]);
    if (style.getPropertyValue('--logo-ring') !== ring) style.setProperty('--logo-ring', ring);
  } else if (style.getPropertyValue('--logo-ring')) style.removeProperty('--logo-ring');
  const page = getComputedStyle(doc.documentElement);
  const ring = normalizeColor(page.getPropertyValue('--logo-ring').trim(), (name) => page.getPropertyValue(name)) ?? colours.accent;
  const tab = doc.querySelector<HTMLLinkElement>('link[rel="icon"][type="image/svg+xml"]');
  const href = `data:image/svg+xml,${encodeURIComponent(tabIcon(known(dataset.logo), { ...colours, ring }))}`;
  if (tab && tab.getAttribute('href') !== href) tab.setAttribute('href', href);
}

/** Shows the saved style: in every logo on the page, the tab icon, and the home-screen icon and manifest, which come from its folder. */
export function applyLogo(doc: Document = document): void {
  const style = known(readPref<unknown>('logo', DEFAULT_LOGO));
  doc.documentElement.dataset.logo = style;
  for (const link of doc.querySelectorAll('link[href*="/v2-assets/logo/"]')) {
    const href = link.getAttribute('href')!;
    const next = href.replace(/\/logo\/[a-z]+\//, `/logo/${style}/`);
    if (next !== href) link.setAttribute('href', next);
  }
  paintLogo(doc);
  listeners.forEach((tell) => tell());
}

/** Applies the logo and keeps its colours those of the page: another theme, a theme held to look at, own colours, a mod, light and dark. */
export function startLogo(): () => void {
  applyLogo();
  const watch = new MutationObserver(() => paintLogo(document));
  watch.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme', 'data-preset', 'data-custom', 'data-rich', 'data-oled', 'style'] });
  return () => watch.disconnect();
}

export function chooseLogo(style: LogoStyle): void {
  writePref('logo', style);
  applyLogo();
}

const subscribe = (tell: () => void) => { listeners.add(tell); return () => { listeners.delete(tell); }; };
export const useLogoStyle = (): LogoStyle => useSyncExternalStore(subscribe, () => known(document.documentElement.dataset.logo), () => DEFAULT_LOGO);
