'use strict';
// noevia#4074: whether Diary text is in play in a turn. Everything that would take a turn off this box asks here.
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const { Worker, isMainThread, parentPort, workerData } = require('node:worker_threads');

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
/** 'yes', 'no', or 'unknown' when the mark cannot be read. */
function markUse(dir, chatKey) {
  try { fs.statSync(markFile(dir, chatKey)); return 'yes'; } catch (e) {
    if (e.code === 'ENOENT') return 'no';
    // Unreadable counts as marked (the chat stays closed to remote tools); the code only, never a path or any content.
    console.warn(`[diary] the chat's Diary mark cannot be read (${e.code || 'error'}); remote tools are refused in it`);
    return 'unknown';
  }
}
const diaryMarked = (dir, chatKey) => markUse(dir, chatKey) !== 'no';

/** The key a Diary tool's mark is written under, and read from: the chat's id, else its space, else none (the
 *  executor's own `chatKey`). A turn with neither shares one mark with every other such turn. */
const markKey = ({ chatId, spaceId } = {}) => chatId || spaceId || '-';

/** Whether this chat has used the Diary: the request's history, the chat's mark, or its stored transcript with its archive. The
 *  web client replays a Diary reply as plain assistant text, so the history alone does not show it. 'yes', 'no', or
 *  'unknown' when a mark or transcript cannot be read: the caller must not go on then either, only the reason it gives differs. */
async function diaryUse({ workspace, chatId, spaceId, history }) {
  if (diaryToolIn(history)) return 'yes';
  if (!workspace?.dir) return 'unknown';
  const marked = markUse(workspace.dir, markKey({ chatId, spaceId }));
  if (marked !== 'no' || !chatId) return marked;
  // What was moved out of a long chat's transcript counts too: a Diary call from before there were marks may stand only there.
  const onDisk = require('./chat-lists.cjs').safeChatId(chatId) ? await everDiaryUse(workspace.dir, chatId) : 'no';
  if (onDisk !== 'no' || typeof workspace?.transcripts?.read !== 'function') return onDisk;
  try { return diaryToolIn((await workspace.transcripts.read(String(chatId))).history) ? 'yes' : 'no'; } catch { return 'unknown'; }
}

/** [diaryUse] as yes or no: what cannot be read counts as yes. */
const diaryTouched = async (turn) => (await diaryUse(turn)) !== 'no';

// Reading a chat's two files (noevia#4688). A long chat's hold many megabytes, and everybody waits while they are read
// on the main thread, so only small ones are read there; the others are read in a worker, one chat at a time.
const SMALL_BYTES = 256 * 1024;
const SCAN_MS = 60_000;
const AT_REST_MS = 2000;
const CLEAN_CHATS = 500;
const PIECE = 1024 * 1024;

/** Whether a Diary call stands in the transcript or in the archive (one entry a line). Throws when either cannot be read. */
function diaryInFiles({ transcript, archive }) {
  const open = (file) => { try { return fs.openSync(file, 'r'); } catch (e) { if (e.code === 'ENOENT') return null; throw e; } };
  // The transcript first: what the front moves from it meanwhile is then found in the archive.
  let fd = open(transcript);
  if (fd !== null) {
    let stored;
    try { stored = fs.readFileSync(fd, 'utf8'); } finally { fs.closeSync(fd); }
    if (stored && diaryToolIn(JSON.parse(stored))) return true;
  }
  fd = open(archive);
  if (fd === null) return false;
  const inLine = (bytes) => { const line = bytes.toString('utf8'); return !!line.trim() && diaryToolIn(JSON.parse(line)); };
  try {
    const piece = Buffer.allocUnsafe(PIECE);
    let begun = [];
    for (;;) {
      const n = fs.readSync(fd, piece, 0, PIECE, null);
      if (!n) return inLine(Buffer.concat(begun));
      let from = 0;
      for (let at = piece.indexOf(10); at !== -1 && at < n; at = piece.indexOf(10, from)) {
        begun.push(piece.subarray(from, at));
        if (inLine(Buffer.concat(begun))) return true;
        begun = []; from = at + 1;
      }
      if (from < n) begun.push(Buffer.from(piece.subarray(from, n)));
    }
  } finally { fs.closeSync(fd); }
}

function inWorker(files) {
  return new Promise((resolve, reject) => {
    const worker = new Worker(__filename, { workerData: { noeviaDiaryFiles: files }, env: {}, execArgv: [] });
    const end = (fn, value) => { clearTimeout(timer); worker.terminate().catch(() => {}); fn(value); };
    const unread = () => end(reject, Error('The chat could not be read.'));
    const timer = setTimeout(unread, SCAN_MS);
    worker.once('message', (used) => (typeof used === 'boolean' ? end(resolve, used) : unread()));
    worker.once('error', unread);
    worker.once('exit', unread);
  });
}
let workerTurn = Promise.resolve();
function readApart(files) {
  const mine = workerTurn.then(() => inWorker(files));
  workerTurn = mine.catch(() => {});
  return mine;
}

/** Both files as they are now. `id` differs after any change, also one that keeps the length and sets the date back;
 *  `atRest`: the last change is long enough ago that a next one cannot carry the same time. */
async function filesNow({ transcript, archive }) {
  const now = Date.now();
  let size = 0, atRest = true;
  const ids = [];
  for (const file of [transcript, archive]) {
    try {
      const s = await fs.promises.stat(file, { bigint: true });
      size += Number(s.size);
      atRest = atRest && now - Number(s.ctimeMs) > AT_REST_MS;
      ids.push([s.dev, s.ino, s.size, s.mtimeNs, s.ctimeNs].join(':'));
    } catch (e) { if (e.code !== 'ENOENT') throw e; ids.push('none'); }
  }
  return { id: ids.join(' '), size, atRest };
}

// Chats found without a Diary call: their files' `id` and nothing of what is in them. A yes is not kept here, it is the mark's.
const clean = new Map();
async function diaryOnDisk(files) {
  for (let attempt = 0; attempt < 3; attempt++) {
    const before = await filesNow(files);
    if (clean.get(files.transcript) === before.id) return false;
    let used, failed;
    try { used = before.size > SMALL_BYTES ? await readApart(files) : diaryInFiles(files); } catch (e) { failed = e; }
    if (used) return true;
    // Changed while it was read: what was found (or a line cut short) says nothing about it now.
    if ((await filesNow(files)).id !== before.id) continue;
    if (failed) throw failed;
    clean.delete(files.transcript);
    if (before.atRest) {
      if (clean.size >= CLEAN_CHATS) clean.delete(clean.keys().next().value);
      clean.set(files.transcript, before.id);
    }
    return false;
  }
  throw Error('The chat kept changing while it was read.');
}

// Those who ask about the same chat at once ask one after the other: the second finds what the first one kept.
const asking = new Map();
function inTurn(files) {
  const mine = (asking.get(files.transcript) || Promise.resolve()).catch(() => {}).then(() => diaryOnDisk(files));
  asking.set(files.transcript, mine);
  const done = () => { if (asking.get(files.transcript) === mine) asking.delete(files.transcript); };
  mine.then(done, done);
  return mine;
}

/** Whether this chat ever used the Diary, from what is on disk: its mark, its stored transcript, or the archive its oldest
 *  entries move to. A call found there sets the mark, so it still counts once it is cut from the history. The Rust front's
 *  `chat_graph::used_diary_in` answers the same. 'yes', 'no', or 'unknown' when something cannot be read. */
async function everDiaryUse(dir, chatId) {
  const safe = require('./chat-lists.cjs').safeChatId(chatId);
  if (isDiarySpace(chatId) || isDiaryChatId(chatId)) return 'yes';
  if (!dir || !safe) return 'unknown';
  const marked = markUse(dir, chatId);
  if (marked !== 'no') return marked;
  const file = (name) => path.resolve(dir, name);
  try {
    const used = await inTurn({ transcript: file(`history-${safe}.json`), archive: file(`history-${safe}.archive.jsonl`) });
    if (used) { try { markDiaryTouched(dir, chatId); } catch { /* still a yes */ } return 'yes'; }
    // A Diary tool may have run in this chat meanwhile.
    return markUse(dir, chatId);
  } catch { return 'unknown'; }
}

/** [everDiaryUse] as yes or no: what cannot be read counts as yes. */
const everUsedDiary = async (dir, chatId) => (await everDiaryUse(dir, chatId)) !== 'no';

/** A tool call that sends what it is given off this server: an MCP server that is not noevia's own (`internal`) or the
 *  owner's Nextcloud (`nextcloud`, where the Diary itself lives). That takes the web search and crawl boxes, the
 *  public-registry servers and any other remote one; a server the list does not know counts as remote. */
function remoteServer(server) {
  return !server || (server.auth !== 'internal' && server.auth !== 'nextcloud');
}

/** The fixed answer to a remote tool call in a chat that has used the Diary. It names nothing the call held. */
const REMOTE_TOOL_TEXT = 'ERROR: This chat has used your Diary, so a tool that sends its request off this server was not run. Nothing was sent. Use a source on this server, or start a new chat.';
/** The same where it could not be told whether the chat has: held back all the same. */
const REMOTE_TOOL_UNCHECKED_TEXT = 'ERROR: This chat could not be checked just now, so a tool that sends its request off this server was not run. Nothing was sent. Use a source on this server, or start a new chat.';

module.exports = { remoteServer, REMOTE_TOOL_TEXT, REMOTE_TOOL_UNCHECKED_TEXT, normaliseDiaryId, isDiarySpace, isDiaryChatId, isDiaryScope, isDiaryTool, diaryToolIn, markDiaryTouched, diaryMarked, diaryUse, diaryTouched, everUsedDiary, markKey };

if (!isMainThread && workerData?.noeviaDiaryFiles) {
  // The answer and nothing else: an error's text could quote the chat.
  let used = null;
  try { used = diaryInFiles(workerData.noeviaDiaryFiles); } catch { /* unread */ }
  parentPort.postMessage(used);
}
