// Per-account favourite model ids for the chat model picker (#791, #1643).
// Stored per account in localStorage, cleared on sign-out and on account switch, and never
// written without a signed-in userId or from a tab whose account was replaced elsewhere.
import { safeLocal } from './safe-storage';

export const FAVORITE_MODELS_KEY = 'noevia.v2.favoriteModels';
export const FAVORITE_MODELS_OWNER_KEY = 'noevia.v2.favoriteModels-owner';
const MAX_FAVORITES = 50;

let writesBlocked: () => boolean = () => false;

/** Installs the cross-tab stale-account write guard (#1643). */
export function guardFavoriteWrites(blocked: () => boolean): void {
  writesBlocked = blocked;
}

/** Storage key for one signed-in account's favourite models, or empty string when unsigned. */
export function favoriteModelsKey(userId?: string | null): string {
  const id = typeof userId === 'string' ? userId.trim() : '';
  return id ? `${FAVORITE_MODELS_KEY}:${id}` : '';
}

function parseFavoriteList(raw: string | null): string[] | null {
  if (!raw) return null;
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    const seen = new Set<string>();
    const out: string[] = [];
    for (const item of parsed) {
      if (typeof item === 'string' && item.trim() && !seen.has(item)) {
        seen.add(item);
        out.push(item);
        if (out.length >= MAX_FAVORITES) break;
      }
    }
    return out;
  } catch {
    return [];
  }
}

/** Reads the signed-in account's favourite model ids; never falls back to the unscoped legacy key. */
export function readFavoriteModels(userId?: string | null): string[] {
  const key = favoriteModelsKey(userId);
  if (!key) return [];
  return parseFavoriteList(safeLocal.get(key)) ?? [];
}

/** Saves the signed-in account's favourite model ids; refuses to write without a userId or after an account switch elsewhere. */
export function writeFavoriteModels(ids: readonly string[], userId?: string | null): void {
  const id = typeof userId === 'string' ? userId.trim() : '';
  if (!id || writesBlocked()) return;
  try {
    safeLocal.set(`${FAVORITE_MODELS_KEY}:${id}`, JSON.stringify(ids.slice(0, MAX_FAVORITES)));
    safeLocal.set(FAVORITE_MODELS_OWNER_KEY, id);
  } catch {
    // Storage quota or private mode: ignore silently.
  }
}

/** Toggles one model id in the favourite list without mutating the input array. */
export function toggleFavoriteModel(ids: readonly string[], id: string): string[] {
  if (!id.trim()) return [...ids];
  if (ids.includes(id)) return ids.filter((x) => x !== id);
  return [id, ...ids].slice(0, MAX_FAVORITES);
}

/** Sign-in (#791): one-shot migration of the legacy unscoped key ONLY when the previous browser owner matches userId,
 *  then deletes the legacy key and removes any other account's stored favourites. */
export function claimFavoriteModels(userId: string, legacyOwner: string | null): void {
  const id = typeof userId === 'string' ? userId.trim() : '';
  if (!id) return;
  try {
    const scopedKey = `${FAVORITE_MODELS_KEY}:${id}`;
    const prevOwner = safeLocal.get(FAVORITE_MODELS_OWNER_KEY);
    const legacyRaw = safeLocal.get(FAVORITE_MODELS_KEY);
    const effectivePrevOwner = prevOwner ?? legacyOwner;
    if (legacyRaw !== null) {
      if (effectivePrevOwner === id && safeLocal.get(scopedKey) === null) {
        const migrated = parseFavoriteList(legacyRaw);
        if (migrated && migrated.length > 0) {
          safeLocal.set(scopedKey, JSON.stringify(migrated.slice(0, MAX_FAVORITES)));
        }
      }
      safeLocal.remove(FAVORITE_MODELS_KEY);
    }
    if (prevOwner !== id) {
      const prefix = `${FAVORITE_MODELS_KEY}:`;
      for (const k of safeLocal.keys()) {
        if (k.startsWith(prefix) && k !== scopedKey) safeLocal.remove(k);
      }
    }
    safeLocal.set(FAVORITE_MODELS_OWNER_KEY, id);
  } catch {
    // Storage off: nothing to migrate or clean up.
  }
}

/** Sign-out (#791): removes legacy, owner, and all per-account favourite keys from this browser. */
export function clearFavoriteModels(): void {
  try {
    safeLocal.remove(FAVORITE_MODELS_KEY);
    safeLocal.remove(FAVORITE_MODELS_OWNER_KEY);
    const prefix = `${FAVORITE_MODELS_KEY}:`;
    for (const k of safeLocal.keys()) {
      if (k.startsWith(prefix)) safeLocal.remove(k);
    }
  } catch {
    // Storage off: nothing kept.
  }
}
