import { useCallback, useMemo } from 'react';
import { usePref } from '../lib/persist';
import {
  MODS_STORAGE_KEY,
  normalizeInstalledMods,
  removeMod as removeModFromList,
  setModColors as setModColorsInList,
  resolveThemeModOverrides,
  toggleMod as toggleModInList,
  upsertMod,
  type InstalledMod,
  type ThemeModTokens,
} from './mods-model';

export {
  MAX_INSTALLED_MODS,
  MOD_DISPLAY_FONTS,
  MOD_MONO_FONTS,
  MOD_RADII,
  MOD_UI_FONTS,
  THEME_COLOR_TOKENS,
  THEME_TOKEN_KEYS,
  coloringMods,
  modTokenKeys,
  normalizeInstalledMods,
  parseThemeModJson,
  resolveThemeModOverrides,
  type InstalledMod,
  type ModImportResult,
  type ThemeModTokens,
  type ThemeTokenKey,
} from './mods-model';

/** Installed declarative theme mods, persisted per device like layout preferences. */
export function useMods(): {
  mods: InstalledMod[];
  activeThemeOverrides: ThemeModTokens | null;
  installMod: (mod: InstalledMod) => void;
  toggleMod: (id: string, enabled?: boolean) => void;
  removeMod: (id: string) => void;
  setModColors: (ids: readonly string[], on: boolean) => void;
  clearMods: () => void;
} {
  const [stored, setStored] = usePref<InstalledMod[]>(MODS_STORAGE_KEY, []);
  const mods = useMemo(() => normalizeInstalledMods(stored), [stored]);
  const activeThemeOverrides = useMemo(() => resolveThemeModOverrides(mods), [mods]);

  const installMod = useCallback((mod: InstalledMod) => {
    setStored(upsertMod(mods, mod));
  }, [mods, setStored]);

  const toggleMod = useCallback((id: string, enabled?: boolean) => {
    setStored(toggleModInList(mods, id, enabled));
  }, [mods, setStored]);

  const removeMod = useCallback((id: string) => {
    setStored(removeModFromList(mods, id));
  }, [mods, setStored]);

  const setModColors = useCallback((ids: readonly string[], on: boolean) => {
    setStored(setModColorsInList(mods, ids, on));
  }, [mods, setStored]);

  const clearMods = useCallback(() => {
    setStored([]);
  }, [setStored]);

  return { mods, activeThemeOverrides, installMod, toggleMod, removeMod, setModColors, clearMods };
}
