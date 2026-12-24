import { contrast, mix, normalizeColor, toHex, type CustomColors } from '../shell/theme';

// The frosted glass under a person's own colours. The ten themes have strengths that were measured (tokens.css, --glass-strength); nobody has measured these, so they
// are worked out: as clear as the choice allows, and as solid as it takes for every word on the glass to stay readable over the worst page there can be, a white one
// behind a dark sheet and a black one behind a light sheet. tests/client/v2-own-glass.test.cjs measures the result against the stylesheet's own colours.

export type GlassChoice = 'little' | 'more';
/** What the choice lets through at most: the strengths of the themes. */
export const CLEAREST: Record<GlassChoice, { dark: number; light: number }> = { little: { dark: 64, light: 74 }, more: { dark: 48, light: 62 } };
/** Above this there is nothing to see through any more: then it is solid, and Settings says so. */
export const STILL_GLASS = 90;

const SCRIM = { dark: 0x59 / 255, light: 0x29 / 255 };
const grey = (v: number) => toHex([v, v, v])!; // called, not kept: this file and theme.ts import each other
const AA = 4.6; // a little over 4.5, for the rounding of a browser

/** The colours of the words on the glass (tokens.css `.nv-glass`), and the glass itself. */
function onGlass(c: CustomColors, dark: boolean, choice: GlassChoice, signals: Record<'danger' | 'warning' | 'success', string>) {
  const hex = (v: string) => normalizeColor(v) ?? c.text;
  const base = dark ? hex(`color-mix(in oklab, ${c.bg} 25%, color-mix(in oklab, ${grey(0)} 71%, ${c.text}))`) : c.bg;
  const toText = (share: number) => hex(`color-mix(in oklab, ${c.text} ${share}%, ${base})`);
  const lift = { danger: 34, warning: 46, success: 46 }; const more = { danger: 65, warning: 48, success: 48 };
  const signal = (['danger', 'warning', 'success'] as const).map((k) => {
    const lifted = hex(`color-mix(in oklab, ${signals[k]} ${lift[k]}%, ${c.text})`);
    return choice === 'more' ? hex(`color-mix(in oklab, ${lifted} ${more[k]}%, ${c.text})`) : lifted;
  });
  return { base, words: choice === 'more' ? [c.text, ...signal] : [c.text, toText(94), toText(90), ...signal] };
}

/** How solid the glass has to be, in percent, or null when only solid will do. */
export function ownGlassStrength(c: CustomColors, dark: boolean, choice: GlassChoice, signals: Record<'danger' | 'warning' | 'success', string>): number | null {
  const { base, words } = onGlass(c, dark, choice, signals);
  const behind = mix(grey(0), dark ? grey(255) : grey(0), dark ? SCRIM.dark : SCRIM.light);
  // Words that are hard to read on solid ground already are the colours' own matter (Colors says it); the glass must not make them harder.
  const floor = words.map((w) => Math.min(AA, contrast(w, base)));
  for (let s = CLEAREST[choice][dark ? 'dark' : 'light']; s <= STILL_GLASS; s += 1) {
    const glass = mix(base, behind, s / 100);
    if (words.every((w, i) => contrast(w, glass) >= floor[i])) return s;
  }
  return null;
}
