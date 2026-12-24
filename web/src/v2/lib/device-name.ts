// The name of a signed-in device, from what its browser says about itself (the User-Agent text). Pure, so it is unit-tested.
// It is only what the browser claims. An iPad asks for desktop pages by default and then says "Macintosh", so Safari on it reads
// "Safari on Mac" (DuckDuckGo too): `mayBeIpad` marks those, and the list says so instead of guessing.

export interface DeviceName {
  /** "Chrome", "Safari", or 'noevia' for the Noevia app (worded in the person's language); null when unknown. */
  app: string | null;
  /** "Windows", "iPhone"; null when unknown. */
  system: string | null;
  mayBeIpad: boolean;
}

/** The first match wins. Chrome's name is inside most others' text and Safari's inside nearly all, so those two come last. */
const APPS: readonly (readonly [RegExp, string])[] = [
  [/\bNoevia\//i, 'noevia'],
  [/\b(?:Edg|EdgA|EdgiOS|Edge)\//, 'Edge'],
  [/\b(?:OPR|OPT|OPiOS|OPX)\//, 'Opera'],
  [/\bSamsungBrowser\//, 'Samsung Internet'],
  [/\bVivaldi\//, 'Vivaldi'],
  [/\b(?:DuckDuckGo|Ddg)\//, 'DuckDuckGo'],
  [/\b(?:Firefox|FxiOS)\//, 'Firefox'],
  [/\bEpiphany\//, 'GNOME Web'],
  [/\b(?:Chrome|CriOS|Chromium)\//, 'Chrome'],
  [/\bVersion\/[\d.]+.*\bSafari\//, 'Safari'],
];

/** Android's text also says Linux, so Android comes first; "Windows Phone" says both Android and iPhone and is left unknown. */
const SYSTEMS: readonly (readonly [RegExp, string])[] = [
  [/\biPhone;/, 'iPhone'],
  [/\biPad;/, 'iPad'],
  [/\bAndroid\b/, 'Android'],
  [/\bWindows NT\b/, 'Windows'],
  [/\bCrOS\b/, 'ChromeOS'],
  [/\bMacintosh;/, 'Mac'],
  [/\bLinux\b/, 'Linux'],
];

const first = (list: readonly (readonly [RegExp, string])[], text: string) => list.find(([re]) => re.test(text))?.[1] ?? null;

export function deviceName(userAgent: unknown): DeviceName {
  const text = typeof userAgent === 'string' ? userAgent : '';
  let app = first(APPS, text);
  let system = /\bWindows Phone\b/.test(text) ? null : first(SYSTEMS, text);
  // The iPhone and iPad editions of these browsers, asking for the desktop page: not a Mac, and no telling which of the two.
  if (system === 'Mac' && /\b(?:CriOS|FxiOS|EdgiOS|OPiOS|OPT)\//.test(text)) system = null;
  // Other browsers there borrow Safari's text; Safari itself was never made for these systems.
  if (app === 'Safari' && (system === 'Android' || system === 'Linux' || system === 'ChromeOS')) app = null;
  return { app, system, mayBeIpad: system === 'Mac' && (app === 'Safari' || app === 'DuckDuckGo') };
}
