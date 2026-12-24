import { useState } from 'react';
import { coloringMods, type useMods } from './mods';
import { resolveThemeModOverrides, THEME_COLOR_TOKENS, type ThemeModTokens } from './mods-model';
import type { Look, ThemeChoice, useTheme } from './theme';

/** What to go back to: the look before a pick, and the mods whose colours the pick switched off. */
interface Taken { ids: string[]; names: string[]; before: Look & { theme: ThemeChoice } }

/**
 * Who sets the colours: a change of yours (a mod) or the theme you pick. The last thing you choose wins: picking a theme, Light or Dark, or a colour of your own
 * switches the colours of the mods off (`take`), and `undo` puts it back. A mod is never removed by it, and neither are colours of your own that you made after the pick:
 * then `undo` only switches the mod's colours on again, over them.
 */
export function useColorSource(themeState: ReturnType<typeof useTheme>, modsState: ReturnType<typeof useMods>) {
  const { theme, setTheme, appearance, setAppearance } = themeState;
  const { mods, setModColors } = modsState;
  const [taken, setTaken] = useState<Taken | null>(null);
  const setting = coloringMods(mods);
  // Switched on again, or removed, elsewhere: nothing to undo here.
  const off = taken && taken.ids.some((id) => mods.some((m) => m.id === id && m.colorsOff)) ? taken : null;
  const take = (pageOnly = false): Look => {
    const now: Look = { preset: appearance.preset, custom: appearance.custom };
    const mine = coloringMods(mods, pageOnly);
    if (!mine.length) return now; // an earlier pick can still be undone
    const all: ThemeModTokens = resolveThemeModOverrides(setting) ?? {};
    const modColors: ThemeModTokens = {};
    for (const k of THEME_COLOR_TOKENS) if (all[k]) modColors[k] = all[k];
    setModColors(mine.map((m) => m.id), false);
    setTaken({ ids: mine.map((m) => m.id), names: mine.map((m) => m.name), before: { ...now, theme } });
    return { ...now, modColors };
  };
  const undo = () => {
    if (!off) return;
    setModColors(off.ids, true);
    const madeSince = appearance.custom !== null && JSON.stringify(appearance.custom) !== JSON.stringify(off.before.custom);
    if (!madeSince) {
      setTheme(off.before.theme);
      setAppearance({ ...appearance, preset: off.before.preset, custom: off.before.custom });
    }
    setTaken(null);
  };
  return { setting: setting.map((m) => m.name), off, take, undo };
}
