import { useSyncExternalStore } from 'react';
import { go } from '../shell/routes';

// "Add a model service" asked for from anywhere models are listed (the Models panel, the Models page's own chips): the Models page opens its
// Other services form, brings it into view and puts the cursor in the first field. The ask is a number that counts up, held here so it survives
// the page change that happens right after it, and cleared by the form once it has opened (a later visit to the page must not open it again).

let pending = 0;
let issued = 0;
const listeners = new Set<() => void>();
const emit = () => listeners.forEach((l) => l());

/** Ask for the add form. With `navigate`, also open the Models page (the panel does; the page's own chip is already there). */
export function requestAddService(navigate = true): void {
  issued += 1;
  pending = issued;
  emit();
  if (navigate) go('engine');
}

/** The form has opened for this ask. */
export function addServiceHandled(): void {
  if (pending === 0) return;
  pending = 0;
  emit();
}

/** The ask waiting to be handled (0 when none). Counts up with each new ask, so the same number is never handed over twice. */
export function useAddServiceRequest(): number {
  return useSyncExternalStore(
    (cb) => { listeners.add(cb); return () => { listeners.delete(cb); }; },
    () => pending,
    () => 0,
  );
}
