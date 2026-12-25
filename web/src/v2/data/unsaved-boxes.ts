// What was typed into a project's Instructions or Memory and isn't saved yet, by person and project, for as long as this page is open: opening another page or
// chat takes the card down, not the words. In the page's own memory only, never on the device: a project can hold the Diary's folder, and the page can't tell.
// So a reload loses them, and the browser asks first where it can (a phone mostly doesn't). Gone at a sign-out (session.tsx).

/** `base`: the saved text the typing started from. `sent`: what a save of this page sent off last. `error`: why the last try to save failed. */
export interface InstructionsDraft { draft: string; base: string; sent: string | null; error: string | null }
export interface MemoryDraft { draft: string; base: string[]; error: string | null }
interface Drafts { instructions: InstructionsDraft; memory: MemoryDraft }
export type Box = keyof Drafts;

const unsaved = new Map<string, InstructionsDraft | MemoryDraft>();
const keyOf = (user: string, project: string, box: Box) => JSON.stringify([user, project, box]);

const ask = (e: BeforeUnloadEvent) => { e.preventDefault(); };
/** The question stands as long as there is something to lose, also while its card isn't on the screen. */
function watch(): void {
  if (unsaved.size) window.addEventListener('beforeunload', ask); else window.removeEventListener('beforeunload', ask);
}

export const unsavedDraft = <B extends Box>(user: string, project: string, box: B): Drafts[B] | undefined => unsaved.get(keyOf(user, project, box)) as Drafts[B] | undefined;
export function keepDraft<B extends Box>(user: string, project: string, box: B, draft: Drafts[B]): void { unsaved.set(keyOf(user, project, box), draft); watch(); }
/** Saved or taken back. */
export function dropDraft(user: string, project: string, box: Box): void { unsaved.delete(keyOf(user, project, box)); watch(); }
/** Nobody, or somebody else, is signed in now. */
export function forgetUnsaved(): void { unsaved.clear(); watch(); }
