import { useCallback, useState } from 'react';
import { safeLocal } from '../../shared/safe-storage';

// Small per-device preference store (rail collapsed, theme, last-used model). Phase 2 moves the
// last-used model to the server so it follows the user across devices (spec §4.1).
const PREFIX = 'noevia.v2.';

export function readPref<T>(key: string, fallback: T): T {
  try {
    const raw = safeLocal.get(PREFIX + key);
    return raw === null ? fallback : (JSON.parse(raw) as T);
  } catch {
    return fallback;
  }
}

export function writePref<T>(key: string, value: T) {
  try {
    safeLocal.set(PREFIX + key, JSON.stringify(value));
  } catch {
    /* storage can be unavailable (private mode); the preference then lasts for the session */
  }
}

export function dropPref(key: string) {
  try { safeLocal.remove(PREFIX + key); } catch { /* storage off: nothing is kept */ }
}

export function usePref<T>(key: string, fallback: T): [T, (value: T) => void] {
  const [value, setValue] = useState<T>(() => readPref(key, fallback));
  const set = useCallback((next: T) => {
    setValue(next);
    writePref(key, next);
  }, [key]);
  return [value, set];
}
