import { useEffect, useState } from 'react';

// On mobile the tab bar hides while the on-screen keyboard is open, so only one fixed bottom
// element is visible at a time (spec §3.3). Pinch-zoom shrinks the visual viewport too, so its height is scaled back to layout
// pixels first: only something covering the page (the keyboard) counts.
export function useKeyboardOpen(): boolean {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    const vv = window.visualViewport;
    if (!vv) return;
    const onResize = () => setOpen(vv.height * (vv.scale || 1) < window.innerHeight * 0.75);
    vv.addEventListener('resize', onResize);
    return () => vv.removeEventListener('resize', onResize);
  }, []);
  return open;
}
