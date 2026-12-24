import { useSyncExternalStore } from 'react';
import { readPref, writePref } from './persist';

/** The logo's styles. Each is a folder of files (src/v2/assets/logo/README.md); public/v2-boot.js has the same list. */
export const LOGO_STYLES = ['planet', 'phases'] as const;
export type LogoStyle = (typeof LOGO_STYLES)[number];
export const DEFAULT_LOGO: LogoStyle = 'planet';

const known = (value: unknown): LogoStyle => LOGO_STYLES.find((s) => s === value) ?? DEFAULT_LOGO;
const listeners = new Set<() => void>();

/** Shows the saved style: `data-logo` on the page picks the drawings (noevia-mark.css), and the tab icon, the home-screen icon and the manifest come from its folder. */
export function applyLogo(doc: Document = document): void {
  const style = known(readPref<unknown>('logo', DEFAULT_LOGO));
  doc.documentElement.dataset.logo = style;
  for (const link of doc.querySelectorAll('link[href*="/v2-assets/logo/"]')) {
    const href = link.getAttribute('href')!;
    const next = href.replace(/\/logo\/[a-z]+\//, `/logo/${style}/`);
    if (next !== href) link.setAttribute('href', next);
  }
  listeners.forEach((tell) => tell());
}

export function chooseLogo(style: LogoStyle): void {
  writePref('logo', style);
  applyLogo();
}

const subscribe = (tell: () => void) => { listeners.add(tell); return () => { listeners.delete(tell); }; };
export const useLogoStyle = (): LogoStyle => useSyncExternalStore(subscribe, () => known(document.documentElement.dataset.logo));
