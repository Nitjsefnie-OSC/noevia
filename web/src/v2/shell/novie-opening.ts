// The one moment in which Noevia may ask for his passkey by itself (Security, Dec 24, 2026): right after it was loaded, on her page, in view. Any step away ends
// it for good: another page, the background, half a minute. Only loading the app again makes a new one.
import { parseHash } from './routes';

const RIGHT_AFTER = 30_000;
let state: 'before' | 'fresh' | 'taken' | 'over' = 'before';
let ends = 0;

const end = () => { state = 'over'; };
const isHers = (hash: string) => { const { surface, rest } = parseHash(hash); return surface === 'agents' && !rest[0]; };

/** The app is on the screen. Returns the way to stop watching. */
export function watchOpening(): () => void {
  if (state === 'before') { state = 'fresh'; ends = Date.now() + RIGHT_AFTER; }
  if (window.location.hash && !isHers(window.location.hash)) end();
  const moved = () => { if (!isHers(window.location.hash)) end(); };
  const hidden = () => { if (document.visibilityState !== 'visible') end(); };
  window.addEventListener('hashchange', moved);
  document.addEventListener('visibilitychange', hidden);
  return () => { window.removeEventListener('hashchange', moved); document.removeEventListener('visibilitychange', hidden); };
}
/** True once, for the first look at how she is. */
export function takeOpening(): boolean {
  if (state !== 'fresh') return false;
  state = 'taken';
  return true;
}
/** Whether it is still that moment, now. */
export const stillOpening = (): boolean => state === 'taken' && Date.now() < ends && document.visibilityState === 'visible' && document.hasFocus();
/** For tests: as after a new load. */
export const forgetOpening = (): void => { state = 'before'; };
