// A generated "confirm" card is only a question in the chat. It must never look like a tool approval, never reach
// the approval code, and the preview must send nothing anywhere (plan agents/plans/2026-12-01-web-generative-ui-in-chat.md §6).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const read = (...p) => fs.readFileSync(path.join(__dirname, '../..', ...p), 'utf8');
const renderer = read('src/v2/genui/Renderer.tsx');
const confirmSrc = (() => {
  const from = renderer.indexOf('function Confirm(');
  const to = renderer.indexOf('function Pairs(');
  assert.ok(from > 0 && to > from, 'the Confirm component is in Renderer.tsx');
  return renderer.slice(from, to);
})();

test('the confirm card is neutral: no brand button, no tool-call icons, no approve/allow/deny words, a fixed header and footer', () => {
  assert.doesNotMatch(confirmSrc, /variant="(brand|default|destructive)"/);
  assert.doesNotMatch(confirmSrc, /<Button/, 'no buttons at all: those are the approval\'s shape');
  assert.equal([...confirmSrc.matchAll(/<TapRow /g)].length, 2, 'yes and no are choice rows');
  assert.doesNotMatch(confirmSrc, /\b(Check|X|Shield|Lock|Wrench|Terminal)\b/, 'no tool-call or status icons');
  assert.doesNotMatch(confirmSrc, /approv|allow|deny|denied|grant|permission/i);
  assert.doesNotMatch(confirmSrc, /ring-|border/, 'tone, not outlines');
  assert.match(confirmSrc, /t\('chat\.genui\.confirmHeader'\)/);
  assert.match(confirmSrc, /t\('chat\.genui\.confirmFooter'\)/);
  assert.match(confirmSrc, /data-testid="genui-confirm"/);
  assert.doesNotMatch(confirmSrc, /data-testid="[^"]*tool-approval/);
});
test('nothing in the genui folder reaches the approval code or the network', () => {
  for (const f of ['Renderer.tsx', 'schema.ts']) {
    const src = read('src/v2/genui', f).replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/.*$/gm, '').replace(/\s\/\/ .*$/gm, ''); // comments may talk about these words
    assert.doesNotMatch(src, /tool-approvals|decideToolApproval|open-approvals|stop-approvals|settleReply/, f);
    assert.doesNotMatch(src, /\bfetch\(|XMLHttpRequest|WebSocket|sendBeacon|streamChat|EventSource/, f);
    assert.doesNotMatch(src, /dangerouslySetInnerHTML|innerHTML|\bhref=/, f);
  }
});
test('the chat sends a card answer as the next chat turn (use-chat answerUi), never through the approval code; the QA-only list is gone', () => {
  const chat = read('src/v2/surfaces/Chat.tsx');
  assert.doesNotMatch(chat, /__uiEvents|ui-events/, 'the old QA list and its endpoint note are gone');
  assert.match(chat, /onAnswer=\{\(answer, line\) => chat\.answerUi\(m\.id, answer, line\)\}/);
  assert.match(chat, /drawable && chat\.genUi/, 'cards are drawn and answered with the generativeUi switch on');
  const useChat = read('src/v2/data/use-chat.ts');
  const from = useChat.indexOf('const answerUi = useCallback(');
  const to = useChat.indexOf('/** Answer the "this looks sensitive" routing question. */');
  assert.ok(from > 0 && to > from, 'answerUi is in use-chat.ts');
  const answerUi = useChat.slice(from, to);
  assert.match(answerUi, /send\(line, undefined, \{ uiAnswer: answer \}\)/, 'a normal turn with uiAnswer');
  assert.doesNotMatch(answerUi, /decideToolApproval|tool-approvals|answerInFlight|declinedOnStop/);
  const shared = read('src/shared/genui-answer.ts');
  assert.doesNotMatch(shared, /tool-approvals|decideToolApproval|open-approvals|stop-approvals|\bfetch\(/);
});
test('every locale has the new confirm words and none still has Approve/Reject words for cards', () => {
  for (const loc of ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) {
    const src = read('src/v2/i18n/chat', `${loc}.ts`);
    for (const k of ['confirmHeader', 'confirmFooter', 'yes', 'no', 'answered']) assert.match(src, new RegExp(`"chat\\.genui\\.${k}":`), `${loc} lacks ${k}`);
    for (const k of ['approve', 'approved', 'reject', 'rejected']) assert.doesNotMatch(src, new RegExp(`"chat\\.genui\\.${k}":`), `${loc} still has ${k}`);
  }
});
