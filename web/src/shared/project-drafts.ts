// What was typed into a project's Instructions or Memory and isn't saved yet. It outlives the card, the page and a reload: kept in this page, and on this
// device beside the unsent chat messages (chat-drafts.ts), for one account at a time. Gone once it is saved, taken back, or the project is deleted, at a
// sign-out, and as soon as somebody else signs in. Of a project that has to do with the Diary nothing goes onto the device; there it lives as long as the page.
//
// Beside his words stands the text they started from: the server compares with it before it saves (`was`, rs/crates/server-projects config.rs), so what
// another device changed in the meantime is still noticed days later.
import { safeLocal } from './safe-storage';

const KEY = 'noevia:project-drafts';
const MOST_PROJECTS = 50;
/** Longer than either box can save. More stays in the page only: a text cut short would look as if he had taken the rest out. */
const MOST_CHARS = 40_000;

/** `base`: the saved text the typing started from. `sent`: what a save of this page sent off last. `error`: why the last try to save failed (never on the device). */
export interface InstructionsDraft { draft: string; base: string; sent: string | null; error: string | null }
export interface MemoryDraft { draft: string; base: string[]; error: string | null }
interface Drafts { instructions: InstructionsDraft; memory: MemoryDraft }
export type DraftKind = keyof Drafts;

interface OnDevice { at: number; instructions?: Omit<InstructionsDraft, 'error'>; memory?: Omit<MemoryDraft, 'error'> }
interface Stored { user: string; projects: Record<string, OnDevice> }

const here = new Map<string, InstructionsDraft | MemoryDraft>();
const keyOf = (user: string, project: string, kind: DraftKind) => JSON.stringify([user, project, kind]);

let blocked: () => boolean = () => false;
/** A tab whose account was replaced by another tab's sign-in writes nothing (account-device-state.ts). */
export function guardProjectDraftWrites(fn: () => boolean): void { blocked = fn; }

/** The Diary's own project, or one that reads or writes in its folder. */
export function ofTheDiary(project: { id: string; sourceFolders?: string[]; projectFolder?: string; reservedFolder?: string }): boolean {
  const folders = [...(project.sourceFolders ?? []), project.projectFolder ?? '', project.reservedFolder ?? ''];
  return project.id === 'cowork-diary-extras' || folders.some((f) => f.split(/[\\/]+/).some((part) => /^(diary|cowork-diary-extras)$/i.test(part.trim())));
}

const isText = (v: unknown): v is string => typeof v === 'string';
function good(v: unknown): OnDevice | null {
  const p = v as OnDevice | null;
  if (!p || typeof p !== 'object' || typeof p.at !== 'number') return null;
  const { instructions: i, memory: m } = p;
  return {
    at: p.at,
    ...(i && isText(i.draft) && isText(i.base) ? { instructions: { draft: i.draft, base: i.base, sent: isText(i.sent) ? i.sent : null } } : {}),
    ...(m && isText(m.draft) && Array.isArray(m.base) && m.base.every(isText) ? { memory: { draft: m.draft, base: m.base } } : {}),
  };
}
function read(): Stored | null {
  try {
    const kept = JSON.parse(safeLocal.get(KEY) ?? 'null') as Stored | null;
    if (!isText(kept?.user) || !kept.projects || typeof kept.projects !== 'object') return null;
    const projects: Stored['projects'] = {};
    for (const [id, v] of Object.entries(kept.projects)) { const p = good(v); if (p) projects[id] = p; }
    return { user: kept.user, projects };
  } catch { return null; }
}
/** Changes what the device holds of one project. */
function change(user: string, project: string, to: (p: OnDevice) => OnDevice): void {
  if (!user || blocked()) return;
  const kept = read(), all = kept?.user === user ? kept.projects : {};
  const next = to(all[project] ?? { at: 0 });
  delete all[project];
  if (next.instructions || next.memory) all[project] = next;
  const ids = Object.keys(all).sort((a, b) => all[b].at - all[a].at);
  for (const id of ids.slice(MOST_PROJECTS)) delete all[id];
  if (ids.length) safeLocal.set(KEY, JSON.stringify({ user, projects: all })); else safeLocal.remove(KEY);
}

/** His unsaved words, from this page or, after a reload, from the device. */
export function unsavedDraft<K extends DraftKind>(user: string, project: string, kind: K): Drafts[K] | undefined {
  const key = keyOf(user, project, kind);
  if (!here.has(key) && user) {
    const kept = read(), p = kept?.user === user ? kept.projects[project] : undefined;
    if (kind === 'instructions' && p?.instructions) here.set(key, { ...p.instructions, error: null });
    if (kind === 'memory' && p?.memory) here.set(key, { ...p.memory, error: null });
  }
  return here.get(key) as Drafts[K] | undefined;
}

/** `diary`: only in this page. */
export function keepDraft<K extends DraftKind>(user: string, project: string, kind: K, draft: Drafts[K], diary: boolean): void {
  here.set(keyOf(user, project, kind), draft);
  const { error: _, ...plain } = draft;
  change(user, project, (p) => ({ ...p, at: Date.now(), [kind]: diary || draft.draft.length > MOST_CHARS ? undefined : plain }));
}

/** Saved or taken back. Another tab may hold other words of his for the same box: those stay on the device. */
export function dropDraft(user: string, project: string, kind: DraftKind): void {
  const key = keyOf(user, project, kind), mine = here.get(key);
  here.delete(key);
  if (mine) change(user, project, (p) => (p[kind]?.draft === mine.draft ? { ...p, [kind]: undefined } : p));
}

/** The project is gone, so nobody can come back to its words. */
export function dropProjectDrafts(project: string): void {
  for (const key of [...here.keys()]) if ((JSON.parse(key) as string[])[1] === project) here.delete(key);
  const kept = read();
  if (kept?.projects[project]) change(kept.user, project, () => ({ at: 0 }));
}

/** Somebody signed in: nothing of anybody else stays. */
export function claimProjectDrafts(user: string): void {
  if (safeLocal.get(KEY) !== null && read()?.user !== user) safeLocal.remove(KEY);
  for (const key of [...here.keys()]) if ((JSON.parse(key) as string[])[0] !== user) here.delete(key);
}
export function clearProjectDrafts(): void { here.clear(); safeLocal.remove(KEY); }
/** For tests: what a reload does to this page. */
export function forgetPageDrafts(): void { here.clear(); }
