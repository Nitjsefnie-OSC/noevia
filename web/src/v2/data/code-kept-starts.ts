import { clearDraft, readDraft, writeDraft } from '../../shared/chat-drafts';
import type { CodeAction, StartTask } from '../../shared/code/api';
import { readPref, writePref } from '../lib/persist';

// The last few starts of an account on this device, so that "Try again" outlives the page. The words lie with the drafts: they go with a sign-out or another account. The
// rest is kept for each account, without the way out to the network and its sites: those are for one task and are never kept.
const KEPT = 5;
interface Kept { id: string; repository: string; capabilities: CodeAction[]; harness?: string; promptPreparation?: string; approvePlan?: boolean; /** It had a way out, which is not kept. */ out: boolean }
const keyOf = (user: string) => `codeSent.${user}`;
const wordsOf = (id: string) => `sent-code-${id}`;
const text = (v: unknown): string | undefined => (typeof v === 'string' ? v : undefined);
const kept = (user: string): Kept[] => {
  const v = readPref<unknown>(keyOf(user), []);
  return user && Array.isArray(v) ? v.flatMap((x): Kept[] => (x && typeof x.id === 'string' && typeof x.repository === 'string' && Array.isArray(x.capabilities)
    ? [{ id: x.id, repository: x.repository, capabilities: x.capabilities.filter((a: unknown) => typeof a === 'string'), harness: text(x.harness), promptPreparation: text(x.promptPreparation), approvePlan: x.approvePlan === true || undefined, out: x.out !== false }] : [])) : [];
};

export function keepStart(user: string, id: string, body: StartTask): void {
  if (!user) return;
  const { prompt, domains, capabilities, ...rest } = body;
  const all: Kept[] = [{ ...rest, id, capabilities: capabilities.filter((a) => a !== 'network'), out: domains.length > 0 || capabilities.includes('network') }, ...kept(user).filter((x) => x.id !== id)];
  for (const old of all.slice(KEPT)) clearDraft(wordsOf(old.id));
  writePref(keyOf(user), all.slice(0, KEPT));
  writeDraft(wordsOf(id), prompt);
}

/** `whole`: nothing is missing. One that had a way out is not whole: it is never started without it, unsaid. */
export function keptStart(user: string, id: string): { body: StartTask; whole: boolean } | null {
  const last = kept(user).find((x) => x.id === id);
  const prompt = last ? readDraft(wordsOf(id)) : '';
  if (!last || !prompt) return null;
  const { id: _id, out, ...rest } = last;
  return { body: { ...rest, prompt, domains: [] }, whole: !out };
}
