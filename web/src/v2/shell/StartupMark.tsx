import { NoeviaMark } from '../components/NoeviaMark';

/** What shows for the moment before the first real screen: the pulsing mark. Used while the session is checked and while the interface language's
 *  words arrive, so the person never sees a screen in the wrong language first. */
export function StartupMark() {
  return <div className="flex h-dvh-shell items-center justify-center bg-bg text-fg"><NoeviaMark className="size-9 text-fg motion-safe:nv-mark-pulse" /></div>;
}
