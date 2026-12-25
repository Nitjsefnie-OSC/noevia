'use strict';
// noevia#4074: whether Diary text is in play in a turn. Everything that would take a turn off this box asks here.
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');

// Explicit Unicode White_Space (all 25 code points, incl. U+0085 NEL and U+3000) and full Unicode
// Default_Ignorable_Code_Point strip set (Unicode 17.0: 17 ranges, 4,174 code points), matching
// rs/crates/policy-leaves/src/diary_scope.rs byte for byte (pinned by
// core/contracts/diary-scope-parity.v1.vectors.json, noevia#4222, noevia#4249).
const INVISIBLE_RE = /[\u{00AD}\u{034F}\u{061C}\u{115F}-\u{1160}\u{17B4}-\u{17B5}\u{180B}-\u{180F}\u{200B}-\u{200F}\u{202A}-\u{202E}\u{2060}-\u{206F}\u{3164}\u{FE00}-\u{FE0F}\u{FEFF}\u{FFA0}\u{FFF0}-\u{FFF8}\u{1BCA0}-\u{1BCA3}\u{1D173}-\u{1D17A}\u{E0000}-\u{E0FFF}]/gu;
const EDGE_WS_RE = /^[\u0009-\u000D\u0020\u0085\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000]+|[\u0009-\u000D\u0020\u0085\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000]+$/g;
const FULLWIDTH_ASCII_RE = /[\uFF01-\uFF5E]/g;

/** Normalise a Diary identifier identically to Rust `policy_leaves::diary_scope::normalise`:
 *  1. strip invisibles, 2. trim explicit Unicode White_Space (incl. NEL), 3. fold full-width ASCII,
 *  4. map U+0130 `İ` -> `i` and Unicode-lowercase. */
function normaliseDiaryId(value) {
  if (typeof value !== 'string') return '';
  return value
    .replace(INVISIBLE_RE, '')
    .replace(EDGE_WS_RE, '')
    .replace(FULLWIDTH_ASCII_RE, (ch) => String.fromCharCode(ch.charCodeAt(0) - 0xFEE0))
    .replace(/\u0130/g, 'i')
    .toLowerCase();
}

/** Whether `spaceId` names a Diary space (`diary`, `Diary`, `DIARY`, `Diary-notes`, `\u0085Diary`,
 *  `ＤＩＡＲＹ`, `\u200BDiary`, ...): fails closed everywhere (noevia#4222). Non-string values
 *  (e.g. omitted `spaceId`) return false here; HTTP chat endpoints refuse non-nullish non-string
 *  `spaceId` with 400 before turn preparation. */
function isDiarySpace(spaceId) {
  return normaliseDiaryId(spaceId).startsWith('diary');
}

/** Whether `chatId` names a Diary chat (`diary-...` or `diary_...` after normalisation). */
function isDiaryChatId(chatId) {
  const norm = normaliseDiaryId(chatId);
  return norm.startsWith('diary-') || norm.startsWith('diary_');
}

/** The turn belongs to the Diary: its space or a `diary…` one, its extras chats, or the Diary project by either
 *  name (the fixed project, or a chat's context project of a `diary…` chat). */
function isDiaryScope({ spaceId, projectId, chatId } = {}) {
  return isDiarySpace(spaceId) || require('./multimodal-rag.cjs').diaryProject(projectId) || isDiaryChatId(chatId);
}

/** `diary`, `diary_*`, `diary-*` or the Diary's MCP server, in any segment of a namespaced tool name.
 *  Identical to Rust `policy_leaves::diary_scope::is_diary_tool`. */
function isDiaryTool(name) {
  const norm = normaliseDiaryId(String(name || ''));
  return norm.split('__').flatMap((part) => part.split(/[./:]/))
    .some((raw) => {
      const seg = raw.replace(EDGE_WS_RE, '');
      return seg === 'diary' || seg.startsWith('diary_') || seg.startsWith('diary-')
        || seg.startsWith('noevia_diary') || seg.startsWith('noevia-diary');
    });
}

const CALL_LISTS = new Set(['toolCalls', 'tool_calls', 'tools', 'toolInvocations', 'content']);
/** Whether a Diary tool ran anywhere in `value` (a transcript or a request's history): a tool result named for
 *  one, or such a name in a message's call list. Nesting past 64 levels counts as yes. */
function diaryToolIn(value, depth = 0) {
  if (depth > 64) return true;
  if (Array.isArray(value)) return value.some((item) => diaryToolIn(item, depth + 1));
  if (!value || typeof value !== 'object') return false;
  if ((value.role === 'tool' || value.role === 'function') && isDiaryTool(value.name)) return true;
  return Object.entries(value).some(([key, item]) => (CALL_LISTS.has(key) && Array.isArray(item)
    && item.some((call) => isDiaryTool(call?.name ?? call?.toolName ?? call?.function?.name))) || diaryToolIn(item, depth + 1));
}

// The sticky mark: one empty file per chat a Diary tool ran in. It outlives the message that held the call, so
// deleting or editing that message does not clear it.
function markFile(dir, chatKey) {
  const chat = require('./chat-lists.cjs').safeChatId(chatKey) || String(chatKey);
  return path.join(dir, 'diary-touched', crypto.createHash('sha256').update(chat).digest('hex'));
}
function markDiaryTouched(dir, chatKey) {
  const file = markFile(dir, chatKey);
  fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
  fs.writeFileSync(file, '', { mode: 0o600 });
}
function diaryMarked(dir, chatKey) {
  try { fs.statSync(markFile(dir, chatKey)); return true; } catch (e) {
    if (e.code === 'ENOENT') return false;
    // Unreadable counts as marked (the chat stays closed to remote tools); the code only, never a path or any content.
    console.warn(`[diary] the chat's Diary mark cannot be read (${e.code || 'error'}); remote tools are refused in it`);
    return true;
  }
}

/** The key a Diary tool's mark is written under, and read from: the chat's id, else its space, else none (the
 *  executor's own `chatKey`). A turn with neither shares one mark with every other such turn. */
const markKey = ({ chatId, spaceId } = {}) => chatId || spaceId || '-';

/** Whether this chat has used the Diary: the request's history, the chat's mark, or its stored transcript with its archive. The
 *  web client replays a Diary reply as plain assistant text, so the history alone does not show it. A mark or
 *  transcript that cannot be read counts as yes. */
async function diaryTouched({ workspace, chatId, spaceId, history }) {
  if (diaryToolIn(history)) return true;
  if (!workspace?.dir || diaryMarked(workspace.dir, markKey({ chatId, spaceId }))) return true;
  if (!chatId) return false;
  // What was moved out of a long chat's transcript counts too: a Diary call from before there were marks may stand only there.
  if (require('./chat-lists.cjs').safeChatId(chatId) && everUsedDiary(workspace.dir, chatId)) return true;
  if (typeof workspace?.transcripts?.read !== 'function') return false;
  try { return diaryToolIn((await workspace.transcripts.read(String(chatId))).history); } catch { return true; }
}

/** Whether this chat ever used the Diary, from what is on disk: its mark, its stored transcript, or the archive its oldest
 *  entries move to. A call found there sets the mark, so it still counts once it is cut from the history. The Rust front's
 *  `chat_graph::used_diary` answers the same. Anything that cannot be read is yes. */
function everUsedDiary(dir, chatId) {
  const safe = require('./chat-lists.cjs').safeChatId(chatId);
  if (!dir || !safe || isDiarySpace(chatId) || isDiaryChatId(chatId) || diaryMarked(dir, chatId)) return true;
  const read = (name) => {
    try { return fs.readFileSync(path.join(dir, name), 'utf8'); } catch (e) { if (e.code === 'ENOENT') return ''; throw e; }
  };
  try {
    const stored = read(`history-${safe}.json`);
    const archived = read(`history-${safe}.archive.jsonl`).split('\n').filter((line) => line.trim());
    const used = (!!stored && diaryToolIn(JSON.parse(stored))) || archived.some((line) => diaryToolIn(JSON.parse(line)));
    if (used) markDiaryTouched(dir, chatId);
    return used;
  } catch { return true; }
}

/** A tool call that sends what it is given off this server: an MCP server that is not noevia's own (`internal`) or the
 *  owner's Nextcloud (`nextcloud`, where the Diary itself lives). That takes the web search and crawl boxes, the
 *  public-registry servers and any other remote one; a server the list does not know counts as remote. */
function remoteServer(server) {
  return !server || (server.auth !== 'internal' && server.auth !== 'nextcloud');
}

/** The fixed answer to a remote tool call in a chat that has used the Diary. It names nothing the call held. */
const REMOTE_TOOL_TEXT = 'ERROR: This chat has used your Diary, so a tool that sends its request off this server was not run. Nothing was sent. Use a source on this server, or start a new chat.';

module.exports = { remoteServer, REMOTE_TOOL_TEXT, normaliseDiaryId, isDiarySpace, isDiaryChatId, isDiaryScope, isDiaryTool, diaryToolIn, markDiaryTouched, diaryMarked, diaryTouched, everUsedDiary, markKey };
