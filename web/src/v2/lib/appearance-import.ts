import { apiFetch } from '../../shared/api';
import { safeLocal } from '../../shared/safe-storage';
import type { ThemeChoice } from '../shell/theme';

// B4 + A10: classic saves each account's light / dark / system choice and palettes on the server (/api/profile/appearance).
// A person who has used classic (or another v2 device) and opens v2 on a fresh device keeps that mode once on first load;
// choosing light / dark / system in v2 Settings saves it back via PUT /api/profile/appearance while preserving classic's palettes.

const LOCAL_CHOICE_KEY = 'noevia.v2.theme';
const importedKey = (userId: string) => `noevia.v2.appearance-imported:${userId}`;
const isChoice = (v: unknown): v is ThemeChoice => v === 'light' || v === 'dark' || v === 'system';

const CLASSIC_PALETTES = ['warm', 'cool', 'neutral', 'sage', 'iris'] as const;
type ClassicPalette = (typeof CLASSIC_PALETTES)[number];
const isPalette = (v: unknown): v is ClassicPalette => typeof v === 'string' && (CLASSIC_PALETTES as readonly string[]).includes(v);

export type ImportOutcome = 'imported' | 'already' | 'kept-local' | 'nothing-saved' | 'failed';

// One read per account at a time: the shell can mount twice while the first answer is still on its way, and each mount asks from the same effect.
const reading = new Map<string, Promise<ImportOutcome>>();
const paletteCache = new Map<string, { light: ClassicPalette; dark: ClassicPalette }>();

function rememberPalettes(userId: string, saved: unknown) {
  if (!saved || typeof saved !== 'object') return;
  const rec = saved as { light?: unknown; dark?: unknown };
  if (isPalette(rec.light) && isPalette(rec.dark)) {
    paletteCache.set(userId, { light: rec.light, dark: rec.dark });
  }
}

export function importAccountAppearance(userId: string, apply: (choice: ThemeChoice) => void): Promise<ImportOutcome> {
  if (!userId) return Promise.resolve('failed');
  const running = reading.get(userId);
  if (running) return running;
  const run = importOnce(userId, apply).finally(() => reading.delete(userId));
  reading.set(userId, run);
  return run;
}

async function importOnce(userId: string, apply: (choice: ThemeChoice) => void): Promise<ImportOutcome> {
  if (safeLocal.get(importedKey(userId)) !== null) return 'already';
  const done = (outcome: ImportOutcome): ImportOutcome => { safeLocal.set(importedKey(userId), '1'); return outcome; };
  if (safeLocal.get(LOCAL_CHOICE_KEY) !== null) return done('kept-local');
  let saved: unknown;
  try {
    const response = await apiFetch('/api/profile/appearance');
    if (!response.ok) return 'failed'; // asked again on the next load
    saved = await response.json();
  } catch { return 'failed'; }
  rememberPalettes(userId, saved);
  // A choice made in v2 while the answer was on its way wins.
  if (safeLocal.get(LOCAL_CHOICE_KEY) !== null) return done('kept-local');
  if (saved === null) return done('nothing-saved');
  const theme = (saved as { theme?: unknown } | null)?.theme;
  if (!isChoice(theme)) return 'failed';
  apply(theme);
  return done('imported');
}

/** Save the light / dark / system choice to PUT /api/profile/appearance so other devices follow it, preserving any server-stored classic palettes. */
export async function saveAccountTheme(userId: string, theme: ThemeChoice): Promise<boolean> {
  if (!userId || !isChoice(theme)) return false;
  let palettes = paletteCache.get(userId);
  if (!palettes) {
    try {
      const response = await apiFetch('/api/profile/appearance');
      if (response.ok) rememberPalettes(userId, await response.json());
    } catch { /* fall back to default palettes below */ }
    palettes = paletteCache.get(userId) ?? { light: 'warm', dark: 'warm' };
  }
  try {
    const response = await apiFetch('/api/profile/appearance', {
      method: 'PUT',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ theme, light: palettes.light, dark: palettes.dark }),
    });
    if (!response.ok) return false;
    paletteCache.set(userId, palettes);
    return true;
  } catch {
    return false;
  }
}
