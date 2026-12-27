'use strict';
// A chat-list save as the server takes it (core/server/chat-lists.cjs mergeChats): each sent chat replaces the stored one
// with its id or is added, every other stored chat stays (#4710: the page sends only the chat that changed).
function mergeSaved(stored, sent) {
  const byId = new Map((stored || []).map((c) => [c.id, c]));
  for (const chat of sent) byId.set(chat.id, chat);
  return [...byId.values()].sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0));
}
module.exports = { mergeSaved };
