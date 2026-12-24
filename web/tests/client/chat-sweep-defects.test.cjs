// Sweep: chat send/persist/load and the chat surface. Source-level checks in the style of chat-title.test.cjs:
// the hook and the surface are React modules, so each fix is pinned by the code shape that carries it.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const read = (p) => fs.readFileSync(path.join(__dirname, '../../', p), 'utf8');
const hook = read('src/v2/data/use-chat.ts');
const streams = read('src/v2/data/chat-streams.ts');
const chat = read('src/v2/surfaces/Chat.tsx');
const en = read('src/v2/i18n/chat/en-GB.ts');
const sendBody = hook.slice(hook.indexOf('const send = useCallback'), hook.indexOf('const stop = useCallback'));
// The part of send() that runs before its first await: the guard and the stream start must both be here.
const sendHead = sendBody.slice(0, sendBody.search(/(?:await|return) startChatStream\(/));
const streamSendBody = streams.slice(streams.indexOf('export async function startChatStream'), streams.indexOf('export function stopChatStream'));
const streamSendHead = streamSendBody.slice(0, streamSendBody.indexOf('await opts.upsertChat('));

test('defect 1: each stream persists under its own entry chatId and revision, and switching chats never aborts or drops it', () => {
  assert.doesNotMatch(hook, /abort\.current\?\.abort\(\)/);
  assert.doesNotMatch(hook, /if \(loadedFor\.current !== id\) return;/);
  assert.match(streams, /function persistEntry\(entry: ChatStreamEntry, msgs: Message\[\]\): void \{[\s\S]*?chatId: entry\.chatId,[\s\S]*?getRevision: \(\) => entry\.revision,/);
});

test('defect 2: the streaming guard is set before the await that saves the user turn', () => {
  assert.ok(streamSendHead.includes('acquireEntry(chatId, initialMessages, controller'), 'the controller is registered before the first await');
  assert.match(streamSendHead, /markChatStreaming\(chatId, true\)/);
  assert.doesNotMatch(sendHead, /&& streaming\)/, 'the guard reads the manager, not the render-time state');
  assert.match(sendHead, /if \(isChatStreaming\(chatId\)\) return(?: \{ started: false \})?;/);
});

test('defect 3: three save conflicts surface through the save error path instead of dropping the save', () => {
  assert.match(streams, /attempt\+\+\) \{[\s\S]*?\}\s*(\/\/[^\n]*\n\s*)*throw new Error\(/);
});

test('defect 4: switching from a loading chat to a new chat clears the loading flag', () => {
  assert.match(hook, /if \(!existing\) \{ setLoading\(false\);/);
});

test('defect 5: the stopped sender label is worded through the translation, the stored token stays English', () => {
  assert.match(chat, /import \{ senderLabelText \} from '\.\.\/lib\/sender-label';/);
  assert.match(chat, /senderLabelText\(t, m\.senderLabel\)/);
  assert.doesNotMatch(chat, /\[m\.senderLabel, statsLine/);
});

test('defect 6: a project-started chat is derived from the open chat id, and later chats are not filed under it', () => {
  assert.doesNotMatch(chat, /useState\(\(\) => peekProjectChat/);
  assert.match(chat, /const started = peekProjectChat\(chatId\);/);
  assert.match(chat, /row \? row\.projectId \?\? null : started\?\.projectId \?\? freshHere\?\.projectId \?\? null/);
});

test('defect 7: a failed history load is shown, not the empty greeting, and sends that would overwrite it are blocked', () => {
  assert.match(hook, /historyFailedRef\.current = true/);
  assert.match(sendHead, /if \(historyFailedRef\.current\) \{ setSaveError\(t\('chat\.loadFailed'\)\); return(?: \{ started: false \})?; \}/);
  assert.match(hook, /return \{ chatId, messages, loading, streaming, saveError, historyFailed,/);
  assert.match(chat, /const empty = messages\.length === 0 && !chat\.loading && !chat\.historyFailed;/);
});

test('defect 8: a failed tool approval or routing choice is caught and shown, not swallowed', () => {
  assert.doesNotMatch(chat, /decideTool\(m\.id, id, d\)\.catch\(\(\) => undefined\)/);
  assert.match(chat, /chat\.approval\.sendFailed/);
  assert.match(chat, /'local'\)\.catch\(/);
  assert.match(chat, /'cloud'\)\.catch\(/);
  assert.match(chat, /chat\.routing\.decideError/);
});

test('defect 9: the stopped-reply note is a translation key, not an English literal', () => {
  assert.doesNotMatch(chat, /'Stopped\.'/);
  assert.match(chat, /t\('chat\.stoppedByYou'\)/);
  assert.match(en, /"chat\.stoppedByYou": "Stopped\."/);
});

test('#173 review: Copy chat words the sender like the sender line, so a code-task reply (saved as "Task", or the old brand) reads in the interface language', () => {
  const transcript = chat.slice(chat.indexOf('const transcript = () =>'), chat.indexOf('\n', chat.indexOf('const transcript = () =>')));
  assert.match(transcript, /senderLabelText\(t, m\.senderLabel\)/);
  assert.doesNotMatch(transcript, /\(\$\{m\.senderLabel\}\)/, 'the raw stored token is never copied');
});
