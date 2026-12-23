// The ticks a person puts on a checklist card. They stay on this device: only the card's own id (made by the server) and one digit per row are
// kept, never a word of the card. The newest 200 cards are remembered; signing out or another account signing in forgets them all.
import { accountChangedElsewhere } from '../../shared/account-session';
import { safeLocal } from '../../shared/safe-storage';
import { CARD_TICKS_KEY as KEY } from '../../shared/account-device-state';

const CARDS = 200;

function load(): [string, string][] {
  try {
    const v: unknown = JSON.parse(safeLocal.get(KEY) ?? '[]');
    return Array.isArray(v) ? v.filter((x): x is [string, string] => Array.isArray(x) && x.length === 2 && typeof x[0] === 'string' && typeof x[1] === 'string' && /^[01]{1,30}$/.test(x[1])) : [];
  } catch { return []; }
}

/** The saved ticks of a card's checklist, or undefined when there are none that fit its `count` rows. */
export function savedTicks(card: string, count: number): boolean[] | undefined {
  const found = load().find(([k]) => k === card)?.[1];
  return found?.length === count ? [...found].map((c) => c === '1') : undefined;
}

export function saveTicks(card: string, on: readonly boolean[]): void {
  if (accountChangedElsewhere()) return;
  safeLocal.set(KEY, JSON.stringify([...load().filter(([k]) => k !== card), [card, on.map((v) => (v ? '1' : '0')).join('')]].slice(-CARDS))); // full or blocked storage: the ticks last as long as the page
}
