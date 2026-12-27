import { useState } from 'react';
import { safeSession } from '../../shared/safe-storage';

/** Words in a box of the Diary, kept in this tab under `key` until they are sent or cleared. With another key the box holds that key's words, in the same render. */
export function useTabDraft(key: string, start = ''): { text: string; setText: (text: string) => void; clear: () => void } {
  const [state, setState] = useState(() => ({ key, text: safeSession.get(key) ?? start }));
  let now = state;
  if (state.key !== key) { now = { key, text: safeSession.get(key) ?? start }; setState(now); }
  return {
    text: now.text,
    setText: (text) => { setState({ key, text }); if (text && text !== start) safeSession.set(key, text); else safeSession.remove(key); },
    clear: () => { setState({ key, text: start }); safeSession.remove(key); },
  };
}
