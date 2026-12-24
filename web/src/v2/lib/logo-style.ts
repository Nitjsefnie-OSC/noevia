import { useSyncExternalStore } from 'react';
import { contrast, luminance, mix, readScreenColors, toHex } from '../shell/theme';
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

/** The accent, or the nearest tone on the way to `ink` that stands out from the ground at least 3:1. */
export function ringTone(accent: string, ground: string, ink: string): string {
  for (let share = 1; share > 0; share -= 0.05) {
    const tone = share === 1 ? accent : mix(accent, ink, share);
    if (contrast(tone, ground) >= 3) return tone;
  }
  return ink;
}

// About what a browser's own tab looks like, dark and light: the tab doesn't follow the page.
const TABS = { dark: toHex([53, 54, 58])!, light: toHex([255, 255, 255])! };

/** The tab icon: the smallest drawing in the page's colours, each made to stand out on a dark and on a light tab. */
export function tabIcon(style: LogoStyle, c: { bg: string; text: string; accent: string }): string {
  const [dim, bright] = [c.bg, c.text].sort((a, b) => luminance(a) - luminance(b));
  const colours = (ink: string, tab: string) => `svg{--logo-body:${ink};--logo-ring:${ringTone(c.accent, tab, ink)}}`;
  return logoDrawing(style, 16).replace('>', `><style>${colours(dim, TABS.light)}@media (prefers-color-scheme:dark){${colours(bright, TABS.dark)}}</style>`);
}

/** Puts the page's colours into the logo: a ring too weak on this page gets the nearest tone that isn't, and the tab icon follows. */
function paintLogo(doc: Document): void {
  const colours = readScreenColors();
  if (!colours) return;
  const root = doc.documentElement;
  const ring = ringTone(colours.accent, colours.bg, colours.text);
  if (ring === colours.accent) root.style.removeProperty('--logo-ring');
  else if (root.style.getPropertyValue('--logo-ring') !== ring) root.style.setProperty('--logo-ring', ring);
  const tab = doc.querySelector<HTMLLinkElement>('link[rel="icon"][type="image/svg+xml"]');
  const href = `data:image/svg+xml,${encodeURIComponent(tabIcon(known(root.dataset.logo), colours))}`;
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
