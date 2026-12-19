import type { Message } from './types';

/** The longest title a chat takes from its first message (#1601). */
export const CHAT_TITLE_MAX = 80;

/** The title a chat takes from a message (#1601, #1579). A message past the limit is cut at the last word
 *  boundary that leaves room for the ellipsis, so a title never ends mid-word. A single word too long to
 *  leave a boundary is cut hard, still with the ellipsis, and a surrogate pair is never split. Titles
 *  stored by the old bare `slice(0, 80)` are left as they are; `titleAfterSend` still recognises them. */
export function deriveChatTitle(text: string): string {
  if (text.length <= CHAT_TITLE_MAX) return text;
  let head = text.slice(0, CHAT_TITLE_MAX - 1).replace(/[\uD800-\uDBFF]$/, '');
  const boundary = head.search(/\s\S*$/);
  if (boundary >= CHAT_TITLE_MAX / 2) head = head.slice(0, boundary);
  return head.replace(/\s+$/, '') + '…';
}

/** Placeholder title assigned to server-created project chats until titled (#3418, #3836, #3546).
 *  Matches server persistence (`rs/bins/noevia-server/src/chat_saves.rs` and `core/server/projects.cjs`),
 *  where server-created project chat entries carry no separate provenance bit (the stored meta schema is
 *  pinned to `id`, `title`, `updatedAt`, `preview`). On project chats, `"New task"` is therefore treated
 *  as replaceable by the first prompt / generated title; on free chats, `"New task"` is always preserved. */
export const PROJECT_CHAT_PLACEHOLDER = 'New task';

/** Only an automatically derived or server-generated title follows an edited first prompt (#4105). */
export function titleAfterSend(
  title: string,
  previous: Message[],
  base: Message[] | undefined,
  text: string,
  autoTitle?: string | null,
  isProjectChat = false,
): string {
  const first = previous.find(message => message.role === 'user');
  const placeholder = isProjectChat && title === PROJECT_CHAT_PLACEHOLDER;
  // #3418/#3546: a project chat row can exist before its first send with no title or the "New task" placeholder; its first prompt names it.
  if (!first && (!title?.trim() || placeholder)) return deriveChatTitle(text);
  // Derived means what the first prompt gives now, what the old bare 80-character cut gave,
  // or a server-generated title that the user has not manually renamed (#4105).
  const derived = !!first && (
    title === deriveChatTitle(first.content)
    || title === first.content.slice(0, CHAT_TITLE_MAX)
    || (!!autoTitle && title === autoTitle)
  );
  return base?.length === 0 && derived ? deriveChatTitle(text) : title;
}

/** The longest title the server generates after a chat's first reply (noevia-core chat-title.cjs TITLE_MAX). */
export const GENERATED_TITLE_MAX = 60;

/** #1785/#3546: the title the server generated after the chat's first reply, if the chat should take it. Only a title
 *  still derived from the first message, missing, or the server-created project chat placeholder ("New task") is replaced,
 *  so a name the person gave in the meantime wins. */
export function adoptGeneratedTitle(
  current: string | undefined,
  firstMessage: string,
  incoming: unknown,
  isProjectChat = false,
): string | null {
  if (typeof incoming !== 'string') return null;
  const title = incoming.replace(/\s+/g, ' ').trim().slice(0, GENERATED_TITLE_MAX);
  if (!title || title === current) return null;
  const derived = !current
    || (isProjectChat && current === PROJECT_CHAT_PLACEHOLDER)
    || current === deriveChatTitle(firstMessage)
    || current === firstMessage.slice(0, CHAT_TITLE_MAX)
    || current === firstMessage.trim();
  return derived ? title : null;
}
