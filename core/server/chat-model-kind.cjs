'use strict';
// Which served models can answer a chat-generation prompt. Embedding and reranking models
// return vectors or scores, and the system-one model (marked by its role) routes: a prompt suite of coding,
// writing and reasoning prompts sent to any of them measures nothing (#206).
// Mirrors src/model-kind.ts, which filters the same models out of the picker.
const { isSystemModel } = require('./model-system.cjs');

const NON_CHAT_LABEL = /^(embedding|embeddings|rerank|reranking|reranker)$/i;
// Fallback when the caller/catalogue does not supply `chatCapable` (unreadable catalogue or
// legacy fixtures). When `chatCapable === true` from the structural classifier, labels and
// explicit system roles decide — never the name (sbstndalton/noevia#3560 F4).
const NON_CHAT_NAME = /embed|rerank/i;

function isChatGenerationModel(name, labels = [], chatCapable) {
  const n = String(name || '');
  if (!n || isSystemModel(n) || chatCapable === false) return false;
  if (chatCapable !== true && NON_CHAT_NAME.test(n)) return false;
  return !(Array.isArray(labels) ? labels : []).some((l) => NON_CHAT_LABEL.test(String(l)));
}

/** The requested aliases that are not chat-generation models. `catalogue` is the served list
 *  ({name, labels}) or null when unreadable; an alias missing from it is judged by name alone. */
function nonChatAliases(aliases, catalogue) {
  const rows = Array.isArray(catalogue) ? catalogue : [];
  return (Array.isArray(aliases) ? aliases : []).filter((alias) => {
    const entry = rows.find((m) => m && m.name === alias);
    return !isChatGenerationModel(alias, entry?.labels, entry?.chatCapable);
  });
}

module.exports = { isChatGenerationModel, nonChatAliases };
