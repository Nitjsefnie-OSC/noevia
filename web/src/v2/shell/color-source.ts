import { useState } from 'react';
import { coloringMods, type useMods } from './mods';
import { resolveThemeModOverrides, THEME_COLOR_TOKENS, type ThemeModTokens } from './mods-model';
import type { Look, ThemeChoice, useTheme } from './theme';

/** What to go back to: the look before, the mods whose colours were switched off, and whether colours of one's own were put away. */
interface Taken { ids: string[]; names: string[]; own: boolean; before: Look & { theme: ThemeChoice } }

/**
 * Who sets the colours: a change of yours (a mod), colours of your own, or the theme you pick. The last thing you choose wins: picking a theme, Light, Dark or
 * System, or a colour of your own switches the colours of the mods off (`take`), and `undo` puts it back. A mod is never removed by it, and colours of your own
 * never go without a way back while you are here: `off` holds the first look that was left, through any number of picks. Colours of your own that you made after
 * that stay as well: then `undo` only switches the mod's colours on again, over them.
 */
export function useColorSource(themeState: ReturnType<typeof useTheme>, modsState: ReturnType<typeof useMods>) {
  const { theme, setTheme, appearance, setAppearance } = themeState;
  const { mods, setModColors } = modsState;
  const [taken, setTaken] = useState<Taken | null>(null);
  const setting = coloringMods(mods);
  // Switched on again, or removed, elsewhere: nothing to undo here. The same for own colours that are there again.
  const still = taken ? taken.ids.map((id, i) => ({ id, name: taken.names[i] })).filter(({ id }) => mods.some((m) => m.id === id && m.colorsOff)) : [];
  const names = still.map((m) => m.name);
  const own = taken !== null && taken.own && appearance.custom === null;
  const off = taken && (names.length > 0 || own) ? { names, own } : null;

  /** Before a choice: which mods lose their colours (all, only those that set the page, or none), and whether own colours are put away by it. Gives the look that is left. */
  const take = (which: 'all' | 'page' | 'none' = 'all', leavesOwn = true): Look => {
    const now: Look = { preset: appearance.preset, custom: appearance.custom };
    const mine = which === 'none' ? [] : coloringMods(mods, which === 'page');
    const putsAway = leavesOwn && appearance.custom !== null;
    if (!mine.length && !putsAway) return now; // an earlier choice can still be undone
    const goesOn = off && taken && appearance.custom === null; // nothing new of one's own since: the way back leads to where it began
    // A change that is still off keeps its way back whatever happened to own colours in between; only the look to go back to begins anew with them.
    setTaken({
      ids: [...still, ...mine].map((m) => m.id), names: [...still, ...mine].map((m) => m.name),
      own: (goesOn ? taken.own : false) || putsAway, before: goesOn ? taken.before : { ...now, theme },
    });
    if (!mine.length) return now;
    const all: ThemeModTokens = resolveThemeModOverrides(setting) ?? {};
    const modColors: ThemeModTokens = {};
    for (const k of THEME_COLOR_TOKENS) if (all[k]) modColors[k] = all[k];
    setModColors(mine.map((m) => m.id), false);
    return { ...now, modColors };
  };
  const undo = () => {
    if (!off || !taken) return;
    if (taken.ids.length) setModColors(taken.ids, true);
    const madeSince = appearance.custom !== null && JSON.stringify(appearance.custom) !== JSON.stringify(taken.before.custom);
    if (!madeSince) {
      setTheme(taken.before.theme);
      setAppearance({ ...appearance, preset: taken.before.preset, custom: taken.before.custom });
    }
    setTaken(null);
  };
  return { setting: setting.map((m) => m.name), off, take, undo };
}
