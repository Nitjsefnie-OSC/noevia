import type { Message } from '../../shared/types';

// What the server holds of a chat, as far as this page knows for a fact: the transcript it sent, or the one it just accepted. Asked before a sentence such as
// "Your message and this half are safe" is shown. Nothing known means no such sentence.

type Entry = { role: string; content: string };
const KEEP = 6;
const copies = new Map<string, readonly Entry[]>();

export function rememberServerCopy(chatId: string, history: readonly Entry[]): void {
  copies.delete(chatId);
  copies.set(chatId, history);
  for (const id of copies.keys()) { if (copies.size <= KEEP) break; copies.delete(id); }
}

/** The server has exactly this answer, right after exactly this message. */
export function serverHas(chatId: string, user: Pick<Message, 'content'> | undefined, reply: Pick<Message, 'content'>): boolean {
  if (!user || !reply.content) return false;
  const copy = copies.get(chatId);
  return !!copy?.some((e, i) => i > 0 && e.role === 'assistant' && e.content === reply.content && copy[i - 1].role === 'user' && copy[i - 1].content === user.content);
}
