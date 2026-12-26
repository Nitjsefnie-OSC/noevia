// localStorage and sessionStorage that cannot take the page down. A browser with storage blocked (Safari private tabs, "block all
// cookies", a locked-down policy) throws a SecurityError on every call and often already when the `localStorage` property is read.
// Every access in v2 and in the shared modules goes through here: a call that fails answers null or false, and what was written is
// kept in memory for the life of the page, so the app still works with nothing remembered on the device.

type Kind = 'localStorage' | 'sessionStorage';

/** The part of Storage the helpers use; also what the Diary drafts take, so one object serves both. */
export type StorageLike = Pick<Storage, 'getItem' | 'setItem' | 'removeItem' | 'key' | 'length'>;

export interface SafeStorage extends StorageLike {
  /** The stored text, or null when there is none or the browser refuses. */
  get(key: string): string | null;
  /** True when the browser stored it; false when it refused (the value is then kept in memory for this page). */
  set(key: string, value: string): boolean;
  /** True when the browser removed it; false when it refused (the in-memory copy is removed either way). */
  remove(key: string): boolean;
  /** False when the browser refuses storage altogether (reading the property or a call throws). Writes then live in memory only. */
  usable(): boolean;
  /** True when the browser itself holds this key's newest value: it is still there after a reload. */
  kept(key: string): boolean;
  /** Every key now stored (the in-memory ones too when the browser refuses). */
  keys(): string[];
}

function backing(kind: Kind): Storage | null {
  try { return (globalThis as unknown as Record<Kind, Storage | undefined>)[kind] ?? null; } catch { return null; }
}

function createSafeStorage(kind: Kind): SafeStorage {
  const memory = new Map<string, string>();
  const keys = (): string[] => {
    const found: string[] = [];
    try {
      const store = backing(kind);
      if (store) for (let i = 0; i < store.length; i += 1) { const key = store.key(i); if (key !== null) found.push(key); }
    } catch { /* blocked: only what this page kept in memory is listed */ }
    for (const key of memory.keys()) if (!found.includes(key)) found.push(key);
    return found;
  };
  const get = (key: string): string | null => {
    // The tab's own storage: in memory only when the browser refused the last write, and then newer than whatever is stored. The storage all tabs share is
    // always asked itself: another tab may have written since (which account is signed in, for one).
    if (kind === 'sessionStorage' && memory.has(key)) return memory.get(key)!;
    try { const store = backing(kind); if (store) return store.getItem(key); } catch { /* blocked: the in-memory copy answers */ }
    return memory.get(key) ?? null;
  };
  const set = (key: string, value: string): boolean => {
    try { const store = backing(kind); if (store) { store.setItem(key, value); memory.delete(key); return true; } } catch { /* blocked or full */ }
    memory.set(key, String(value));
    return false;
  };
  const usable = (): boolean => {
    try { const store = backing(kind); if (!store) return false; store.getItem('noevia:probe'); return true; } catch { return false; }
  };
  const remove = (key: string): boolean => {
    memory.delete(key);
    try { const store = backing(kind); if (store) { store.removeItem(key); return true; } } catch { /* blocked */ }
    return false;
  };
  const kept = (key: string): boolean => {
    if (memory.has(key)) return false;
    try { return backing(kind)?.getItem(key) != null; } catch { return false; }
  };
  return {
    get, set, remove, keys, usable, kept,
    getItem: get,
    setItem: (key, value) => { set(key, value); },
    removeItem: (key) => { remove(key); },
    key: (index) => keys()[index] ?? null,
    get length() { return keys().length; },
  };
}

/** `window.localStorage`, safely. */
export const safeLocal: SafeStorage = createSafeStorage('localStorage');
/** `window.sessionStorage`, safely. */
export const safeSession: SafeStorage = createSafeStorage('sessionStorage');
