import { contrast, mix, normalizeColor, toHex, type CustomColors } from '../shell/theme';

// The frosted glass under a person's own colours. The ten themes have strengths that were measured (tokens.css, --glass-strength); nobody has measured these, so they
// are worked out: as clear as the choice allows, and as solid as it takes for every word on the glass to stay readable over the worst page there can be, a white one
// behind a dark sheet and a black one behind a light sheet. tests/client/v2-own-glass.test.cjs measures the result against the stylesheet's own colours.

export type GlassChoice = 'little' | 'more';
/** What the choice lets through at most: the strengths of the themes. */
export const CLEAREST: Record<GlassChoice, { dark: number; light: number }> = { little: { dark: 48, light: 60 }, more: { dark: 30, light: 42 } };
export const CLEAREST_BAR: Record<GlassChoice, { dark: number; light: number }> = { little: { dark: 76, light: 75 }, more: { dark: 68, light: 62 } };
export const CLEAREST_FLOAT: Record<GlassChoice, { dark: number; light: number }> = { little: { dark: 50, light: 62 }, more: { dark: 28, light: 40 } };
/** Above this there is nothing to see through any more: then it is solid, and Settings says so. */
export const STILL_GLASS = 90;

const SCRIM = { dark: 0x59 / 255, light: 0x29 / 255 };
const grey = (v: number) => toHex([v, v, v])!; // called, not kept: this file and theme.ts import each other
/** What tokens.css makes of a grey behind a sheet or a window (--see-tame): `brightness(0.5)` behind a dark one, `contrast(0.5) brightness(1.333)` behind a light one. */
const tamed = (v: number, dark: boolean) => (dark ? v * 0.5 : Math.min(255, (v * 0.5 + 63.75) * 1.333));
const AA = 4.6; // a little over 4.5, for the rounding of a browser

type Signals = Record<'danger' | 'warning' | 'success', string>;
/** The words on a see-through surface (tokens.css `.nv-glass`, and the bars and menus after it): the text, its quieter steps, and the signal words lifted towards it. */
function wordsOn(base: string, c: CustomColors, choice: GlassChoice, signals: Signals, more: Record<keyof Signals, number>): string[] {
  const hex = (v: string) => normalizeColor(v) ?? c.text;
  const toText = (share: number) => hex(`color-mix(in oklab, ${c.text} ${share}%, ${base})`);
  const lift = { danger: 34, warning: 46, success: 46 };
  const signal = (['danger', 'warning', 'success'] as const).map((k) => {
    const lifted = hex(`color-mix(in oklab, ${signals[k]} ${lift[k]}%, ${c.text})`);
    return choice === 'more' ? hex(`color-mix(in oklab, ${lifted} ${more[k]}%, ${c.text})`) : lifted;
  });
  return choice === 'more' ? [c.text, ...signal] : [c.text, toText(94), toText(90), ...signal];
}

/** The least that keeps every word on `base` readable over `behind`, from `clearest` up, or null when only solid will do. */
function least(base: string, words: readonly string[], behind: string, clearest: number): number | null {
  // Words that are hard to read on solid ground already are the colours' own matter (Colors says it); the glass must not make them harder.
  const floor = words.map((w) => Math.min(AA, contrast(w, base)));
  for (let s = clearest; s <= STILL_GLASS; s += 1) {
    const glass = mix(base, behind, s / 100);
    if (words.every((w, i) => contrast(w, glass) >= floor[i])) return s;
  }
  return null;
}

/** How solid a sheet has to be, in percent, or null when only solid will do. */
export function ownGlassStrength(c: CustomColors, dark: boolean, choice: GlassChoice, signals: Signals): number | null {
  const base = dark ? normalizeColor(`color-mix(in oklab, ${c.bg} 25%, color-mix(in oklab, ${grey(0)} 71%, ${c.text}))`) ?? c.text : c.bg;
  const behind = grey(tamed(dark ? 255 * (1 - SCRIM.dark) : 0, dark)); // the shade over the page comes first; over a black one it changes nothing
  return least(base, wordsOn(base, c, choice, signals, { danger: 65, warning: 48, success: 48 }), behind, CLEAREST[choice][dark ? 'dark' : 'light']);
}

const over = (c: CustomColors, dark: boolean, choice: GlassChoice, signals: Signals, grounds: readonly string[], behind: string, clearest: typeof CLEAREST): number | null => {
  const all = grounds.map((base) => least(base, wordsOn(base, c, choice, signals, { danger: 20, warning: 20, success: 14 }), behind, clearest[choice][dark ? 'dark' : 'light']));
  return all.some((s) => s === null) ? null : Math.max(...(all as number[]));
};

/** The same for the bars and the menus, which stand in the page's and the cards' colour, with nothing that tames what is behind them. The message box lies on a bar's
 *  ground, so what is behind it is covered already: its share is fixed (tokens.css, --see-box). */
export const ownBarStrength = (c: CustomColors, dark: boolean, choice: GlassChoice, signals: Signals): number | null =>
  over(c, dark, choice, signals, [c.bg, c.surface], dark ? grey(255) : grey(0), CLEAREST_BAR);

/** And for what floats over the page, in the raised cards' colour or, a side sheet, the cards'. */
export const ownFloatStrength = (c: CustomColors, dark: boolean, choice: GlassChoice, signals: Signals): number | null =>
  over(c, dark, choice, signals, [c.surface, normalizeColor(`color-mix(in oklab, ${c.surface} 90%, ${c.text})`) ?? c.surface], grey(tamed(dark ? 255 : 0, dark)), CLEAREST_FLOAT);
