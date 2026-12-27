import type { HistoryEntry, Message } from '../../shared/types';
import { everyTurn, markOf, type MergeOptions } from '../../shared/transcript-merge';

// What the server holds of a chat, as far as this page knows for a fact: the transcript it sent, or the one it just accepted. Asked before a sentence such as
// "Your message and this half are safe" is shown. Nothing known means no such sentence.

type Entry = HistoryEntry;
const KEEP = 6;
const copies = new Map<string, readonly Entry[]>();
/** The revision each of those copies has at the server. */
const revisions = new Map<string, string | null>();
/** Chats whose copy a running or queued save still needs. */
const needed = new Set<string>();
// Every message of the person the server is known to have had in a chat, by its mark, with the texts of its replies and answers, in every version. Unlike
// the copy, this never shrinks: the server moves a long chat's oldest messages to its archive.
const had = new Map<string, Map<string, Set<string>>>();
// Chats that have an archive.
const archived = new Set<string>();
const nameOf = (e: Entry): string => markOf(e) ?? `:${e.content}`;

export function rememberServerCopy(chatId: string, history: readonly Entry[], revision: string | null = null, archivedCount = 0): void {
  if (archivedCount > 0) archived.add(chatId);
  copies.delete(chatId);
  copies.set(chatId, history);
  revisions.set(chatId, revision);
  const turns = had.get(chatId) ?? new Map<string, Set<string>>();
  had.set(chatId, turns);
  for (const { user, texts } of everyTurn(history)) {
    const known = turns.get(nameOf(user)) ?? new Set<string>();
    turns.set(nameOf(user), known);
    for (const text of texts) known.add(text);
  }
  for (const id of [...copies.keys()]) { if (copies.size <= KEEP) break; if (!needed.has(id) && id !== chatId) { copies.delete(id); revisions.delete(id); had.delete(id); } }
}

/** The chat as the server has it at `revision`, or null when this page does not know that copy. */
export function serverCopyAt(chatId: string, revision: string | null): readonly Entry[] | null {
  return revision !== null && revisions.get(chatId) === revision ? copies.get(chatId) ?? null : null;
}

/** #4581: whether the server is known to have had a message of the person, with all these texts of its turn. */
export function serverHad(chatId: string, message: Entry, texts: readonly string[] = []): boolean {
  const known = had.get(chatId)?.get(nameOf(message));
  return !!known && texts.every((text) => known.has(text));
}

export function noteArchive(chatId: string): void { archived.add(chatId); }
/** For a merge (MergeOptions.gone): the messages that are in the chat's archive when a copy no longer starts with them. Undefined without an archive. */
export const goneFrom = (chatId: string): MergeOptions['gone'] => (archived.has(chatId) ? (message, texts) => serverHad(chatId, message, texts) : undefined);

/** Keeps a chat's copy while saves of it are open. */
export function needServerCopy(chatId: string, needs: boolean): void {
  if (needs) needed.add(chatId); else needed.delete(chatId);
}

/** Sign-out: nothing of any chat stays. */
export function forgetServerCopies(): void {
  copies.clear();
  revisions.clear();
  needed.clear();
  had.clear();
  archived.clear();
}

/** The server has exactly this answer, right after exactly this message. */
export function serverHas(chatId: string, user: Pick<Message, 'content'> | undefined, reply: Pick<Message, 'content'>): boolean {
  if (!user || !reply.content) return false;
  const copy = copies.get(chatId);
  return !!copy?.some((e, i) => i > 0 && e.role === 'assistant' && e.content === reply.content && copy[i - 1].role === 'user' && copy[i - 1].content === user.content);
}

/** The server has this message. */
export const serverHasMessage = (chatId: string, user: Pick<Message, 'content'> | undefined): boolean => !!user && !!copies.get(chatId)?.some((e) => e.role === 'user' && e.content === user.content);
