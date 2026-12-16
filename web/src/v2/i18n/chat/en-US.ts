// CHAT strings in American English: only the words that are spelled differently. Everything else comes from en-GB.
import type { ChatKey } from './en-GB';
export const EN_US_CHAT: Partial<Record<ChatKey, string>> = {
  "chat.memory.estimates": "These are estimates for the next message. When memory passes about {percent}, Noevia summarizes older messages by itself.",
  "chat.memory.covered.one": "{count} older message is summarized. Your full chat is kept.",
  "chat.memory.covered.other": "{count} older messages are summarized. Your full chat is kept.",
  "chat.memory.warnCompact": "The chat memory is getting full. Older messages will be summarized soon; you can compact now.",
  "chat.memory.statusDone": "Done. Older messages are summarized in the chat’s memory. Your full chat is kept.",
  "chat.model.favorites": "Favorites",
  "chat.model.starAdd": "Add {name} to favorites",
  "chat.model.starRemove": "Remove {name} from favorites",
  "chat.model.favoritesEmpty": "No favorite models yet.",
};
