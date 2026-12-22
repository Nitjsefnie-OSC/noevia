import { useEffect } from 'react';

// Glass (.nv-glass in tokens.css) costs a phone work on every frame. A device that says it is small, saves data, or drops frames while the first sheet opens gets the solid
// version for the rest of the visit. The system's "reduce transparency" is handled in the stylesheet.

type Device = { deviceMemory?: number; hardwareConcurrency?: number; connection?: { saveData?: boolean } };
export const smallDevice = (d: Device): boolean => (d.deviceMemory ?? 8) <= 2 || (d.hardwareConcurrency ?? 8) <= 2 || d.connection?.saveData === true;

const FRAMES = 24;
/** Frame gaps in ms, as the sheet opens. The first few hold the work of opening it, so they do not count; what is left must stay near 30 a second. */
export function tooSlow(gaps: readonly number[]): boolean {
  const settled = gaps.slice(6).sort((a, b) => a - b);
  return settled.length >= 12 && settled[Math.floor(settled.length / 2)] > 40;
}

let decided = false;
const solid = () => { decided = true; document.documentElement.dataset.glass = 'solid'; };

/** Called from inside whatever draws glass, so only while that is on screen: frames of a loading page say nothing about it. Decides once. */
export function useGlass(): void {
  useEffect(() => {
    if (decided) return undefined;
    if (smallDevice(navigator as Device)) { solid(); return undefined; }
    if (typeof requestAnimationFrame !== 'function') return undefined;
    const gaps: number[] = [];
    let last = 0;
    let frame = requestAnimationFrame(function step(now) {
      if (document.hidden) return; // a hidden tab draws no frames, so this says nothing: the next sheet looks again
      if (last) gaps.push(now - last);
      last = now;
      if (gaps.length < FRAMES) { frame = requestAnimationFrame(step); return; }
      decided = true;
      if (tooSlow(gaps)) solid();
    });
    return () => cancelAnimationFrame(frame);
  }, []);
}
