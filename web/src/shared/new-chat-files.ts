// The files of a new chat that has not been sent. They are at the server already, in the storage of a chat id no list knows, so this browser remembers which
// id that was and what is on it: after a reload, or back from another chat, the new chat is that one again, with its files, and he can send or remove them.
// Names and places only, never a file or a picture. For the account that attached them; gone with a sign-out, and when another
// account signs in after a session that ended by itself (chat-drafts.ts does the same for text).
import { safeLocal } from './safe-storage';

export const NEW_CHAT_FILES_KEY = 'noevia:new-chat-files';
/** Two tabs may each have one. */
const MOST = 5;
/** The composer's Attached (v2/lib/chat-attach.ts) without its small picture. */
export interface HeldFile { name: string; path: string; image: boolean; assetId?: string }
/** `contextId`: the chat's own storage at the server. */
export interface HeldChat { chatId: string; contextId: string; items: HeldFile[] }

/** Chats that are no unsent new chat any more. */
const over = new Set<string>();
/** Chats this tab has seen held. One that is not in storage any more although this tab did not let go of it: another tab sent it, or gave it up. */
const seen = new Set<string>();
const told = new Set<(chatIds: readonly string[]) => void>();
let blocked: () => boolean = () => false;
/** A tab whose account was replaced in another tab writes nothing (#1643). */
export function guardNewChatFiles(is: () => boolean): void { blocked = is; }

const text = (v: unknown): v is string => typeof v === 'string' && v.length > 0;
/** Only the fields named here are ever stored or read. */
function itemsOf(raw: unknown): HeldFile[] {
  return Array.isArray(raw) ? raw.flatMap((x: Partial<HeldFile> | null) => (x && text(x.name) && text(x.path) ? [{ name: x.name, path: x.path, image: x.image === true, ...(text(x.assetId) ? { assetId: x.assetId } : {}) }] : [])) : [];
}
/** Whose the entry is; null when there is none that can be read. */
function owner(): string | null {
  try { const user = (JSON.parse(safeLocal.get(NEW_CHAT_FILES_KEY) ?? 'null') as { user?: unknown } | null)?.user; return text(user) ? user : null; } catch { return null; }
}
function read(userId: string): HeldChat[] {
  try {
    const all = JSON.parse(safeLocal.get(NEW_CHAT_FILES_KEY) ?? 'null') as { user?: unknown; chats?: unknown } | null;
    if (!all || all.user !== userId || !Array.isArray(all.chats)) return [];
    return all.chats.flatMap((c: Partial<HeldChat> | null) => { const items = itemsOf(c?.items); return c && text(c.chatId) && text(c.contextId) && items.length ? [{ chatId: c.chatId, contextId: c.contextId, items }] : []; });
  } catch { return []; }
}
const write = (userId: string, chats: HeldChat[]): void => {
  if (blocked()) return;
  for (const c of chats.slice(MOST)) seen.delete(c.chatId);
  if (chats.length) safeLocal.set(NEW_CHAT_FILES_KEY, JSON.stringify({ user: userId, chats: chats.slice(0, MOST) })); else safeLocal.remove(NEW_CHAT_FILES_KEY);
};

/** What is held for `chatId`; without one, the new chat that was used last. */
export function heldChat(userId: string, chatId?: string): HeldChat | null {
  const all = read(userId);
  const held = (chatId === undefined ? all[0] : all.find((c) => c.chatId === chatId)) ?? null;
  if (held) seen.add(held.chatId);
  return held;
}
export function holdChat(userId: string, held: HeldChat): void {
  if (over.has(held.chatId)) return;
  const items = itemsOf(held.items);
  write(userId, [...(items.length ? [{ ...held, items }] : []), ...read(userId).filter((c) => c.chatId !== held.chatId)]);
  // Only what really got there: a browser that keeps nothing must not look like another tab that let go.
  if (!heldChat(userId, held.chatId)) seen.delete(held.chatId);
}
/** Sent, whichever way (use-chat.ts, the one place every way of sending goes through), or he started afresh. For good: an upload that ends later does not bring it back. */
export function letGoOfChat(chatId: string): void {
  over.add(chatId);
  const user = owner();
  if (user === null) return;
  const all = read(user);
  if (all.some((c) => c.chatId === chatId)) write(user, all.filter((c) => c.chatId !== chatId));
}
/** Looks whether another tab has sent or given up a chat this one still shows as new. Asked before anything is done with its files, as well as on every sign of
 *  life: a tab that was asleep has missed the other's message. */
export function lookForLetGo(): void {
  const user = owner();
  const held = new Set(user === null ? [] : read(user).map((c) => c.chatId));
  const gone = [...seen].filter((id) => !over.has(id) && !held.has(id));
  if (!gone.length) return;
  for (const id of gone) over.add(id);
  for (const tell of [...told]) tell(gone);
}
/** `tell` hears of every chat another tab let go of, whichever chat is open here. */
export function onLetGoElsewhere(tell: (chatIds: readonly string[]) => void): () => void {
  const stored = (e: StorageEvent) => { if (e.key === NEW_CHAT_FILES_KEY || e.key === null) lookForLetGo(); };
  const awake = () => { if (document.visibilityState !== 'hidden') lookForLetGo(); };
  told.add(tell);
  window.addEventListener('storage', stored);
  window.addEventListener('focus', awake);
  window.addEventListener('pageshow', awake);
  document.addEventListener('visibilitychange', awake);
  return () => {
    told.delete(tell);
    window.removeEventListener('storage', stored);
    window.removeEventListener('focus', awake);
    window.removeEventListener('pageshow', awake);
    document.removeEventListener('visibilitychange', awake);
  };
}
/** Sign-in, before anything is drawn: what is held for another account, or for nobody that can be read, goes. */
export function claimNewChatFiles(userId: string): void {
  if (safeLocal.get(NEW_CHAT_FILES_KEY) !== null && owner() !== userId) safeLocal.remove(NEW_CHAT_FILES_KEY);
}
export function clearNewChatFiles(): void { safeLocal.remove(NEW_CHAT_FILES_KEY); }
