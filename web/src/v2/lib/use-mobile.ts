import { useSyncExternalStore } from 'react';
import { currentDevice, phonePreview, readLayoutMode, usePhonePreview } from './layout-mode';

// One responsive system (§6 rule 5): the same breakpoints as Tailwind's md (768) and lg (1024).
const MOBILE = '(max-width: 767px)';
const TABLET = '(min-width: 768px) and (max-width: 1023px)';
/** Room for a side panel next to the page: the live engine panel is shown from here up and hidden below it, never squeezed. */
const WIDE = '(min-width: 1440px)';

function useMedia(query: string): boolean {
  return useSyncExternalStore(
    (onChange) => {
      const mql = window.matchMedia(query);
      mql.addEventListener('change', onChange);
      return () => mql.removeEventListener('change', onChange);
    },
    () => window.matchMedia(query).matches,
    () => false,
  );
}

// A computer showing the phone layout (Settings > Appearance > Screen layout) counts as a phone, whatever its window width.
/** The same answer as useIsMobile, for code outside React. */
export const isPhoneNow = (): boolean => typeof window !== 'undefined' && (!!window.matchMedia?.(MOBILE).matches || phonePreview(readLayoutMode(), currentDevice()));
export const useIsMobile = () => { const preview = usePhonePreview(); return useMedia(MOBILE) || preview; };
export const useIsTablet = () => { const preview = usePhonePreview(); return useMedia(TABLET) && !preview; };
export const useIsWide = () => { const preview = usePhonePreview(); return useMedia(WIDE) && !preview; };
