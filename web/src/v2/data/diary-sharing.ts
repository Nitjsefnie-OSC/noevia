import { useCallback, useEffect, useState } from 'react';
import { fetchStorageKind } from './diary-api';
import { sharingHidden } from '../lib/diary-storage-model';
import { useSession } from './session';

/** Sent when Settings changed where the Diary is kept (another connection or folder, or the copy into Noevia's storage): the Diary and its menu read again. */
const CHANGED = 'noevia:diary-storage-changed';
export const diaryStorageChanged = (): void => { window.dispatchEvent(new Event(CHANGED)); };
export function useDiaryStorageChanged(onChange: () => void): void {
  useEffect(() => { window.addEventListener(CHANGED, onChange); return () => window.removeEventListener(CHANGED, onChange); }, [onChange]);
}

// The last answer, so the menu does not show an entry late, or for a moment, each time it is opened. A failed read takes it away: it is no longer sure.
let last: { userId: string; hidden: boolean } | null = null;
/** How long the first look-up may take before it counts as unknown. Until then nothing is drawn that might have to go again. */
const LOOK_UP_MS = 1000;

/**
 * Whether the Diary's Sharing entry is hidden (sharingHidden decides). true and false are sure; null is unknown (the look-up failed, or is taking long);
 * undefined is the first moment of the look-up. When it is unknown both places show who has access, the Diary's menu and Settings > Devices: twice is fine,
 * in neither is not. So the menu asks whether it is hidden for sure, and Devices whether the Diary is on this server for sure.
 */
export function useSharingHidden(): boolean | null | undefined {
  const userId = useSession().user.id;
  const [hidden, setHidden] = useState<boolean | null | undefined>(() => (last?.userId === userId ? last.hidden : undefined));
  const [tick, setTick] = useState(0);
  useDiaryStorageChanged(useCallback(() => setTick((n) => n + 1), []));
  useEffect(() => {
    let live = true;
    const slow = setTimeout(() => setHidden((h) => (h === undefined ? null : h)), LOOK_UP_MS);
    void fetchStorageKind().then((kind) => {
      if (!live) return;
      const value = sharingHidden(kind);
      last = value === null ? null : { userId, hidden: value };
      setHidden(value);
    });
    return () => { live = false; clearTimeout(slow); };
  }, [userId, tick]);
  return hidden;
}
