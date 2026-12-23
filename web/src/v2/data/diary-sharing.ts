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

// The last answer, so the menu does not show an entry late, or for a moment, each time it is opened.
let last: { userId: string; hidden: boolean } | null = null;

/** Whether the Diary's Sharing entry is hidden (sharingHidden decides); null until the storage was read once. A failed read hides nothing. */
export function useSharingHidden(): boolean | null {
  const userId = useSession().user.id;
  const [hidden, setHidden] = useState<boolean | null>(() => (last?.userId === userId ? last.hidden : null));
  const [tick, setTick] = useState(0);
  useDiaryStorageChanged(useCallback(() => setTick((n) => n + 1), []));
  useEffect(() => {
    let live = true;
    void fetchStorageKind().then((kind) => {
      if (!live) return;
      const value = sharingHidden(kind);
      last = { userId, hidden: value };
      setHidden(value);
    });
    return () => { live = false; };
  }, [userId, tick]);
  return hidden;
}
