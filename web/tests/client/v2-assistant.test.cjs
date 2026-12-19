'use strict';
// G2 Assistant and style: the person's answer style, reply language and custom instructions, for every member.
// jsdom through Vite SSR with a fetch stub (not a real browser: no layout, focus rings or real timing).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const ADV = { length: 'auto', tone: 'auto', formatting: 'auto', emoji: 'auto' };

function world(over = {}) {
  const st = { rec: { text: 'Prefer metric units.', style: 'concise', advanced: { ...ADV, emoji: 'none' }, language: 'Norwegian' }, failRead: false, failWrite: false, ...over };
  const handler = (rel, method, body) => {
    if (rel !== '/api/account/instructions') return undefined;
    if (method === 'GET') return st.failRead ? json({ error: 'GET /api/account/instructions failed: 500' }, 500) : { ...st.rec, maxChars: 200 };
    if (st.failWrite) return json({ error: 'HTTP 500 /api/account/instructions' }, 500);
    // The server trims the text, as the real one does.
    st.rec = { text: body.text.trim(), style: body.style, advanced: body.advanced, language: body.language };
    return { ...st.rec, maxChars: 200 };
  };
  return { st, handler };
}

const writes = (requests) => requests.filter((r) => r.method === 'PUT');
const mountPane = async (d) => { const m = await d.ssr('/src/v2/shell/AssistantPane.tsx'); await d.mount(d.React.createElement(m.AssistantPane)); await d.settle(); };
const textarea = (d) => d.q('textarea');
const saveBtn = (d) => d.byText('button', 'Save');
const radio = (d, group, name) => d.qa(`[role="radiogroup"][aria-label="${group}"] [role="radio"]`).find((b) => b.textContent.includes(name));

test('a member sees exactly what is saved, with no administrator request', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    assert.equal(textarea(d).value, 'Prefer metric units.');
    assert.equal(radio(d, 'Answer style', 'Concise').getAttribute('aria-checked'), 'true');
    assert.equal(radio(d, 'Emoji', 'None').getAttribute('aria-checked'), 'true');
    assert.equal(d.q('input[placeholder="Match my message"]').value, 'Norwegian');
    // "What the assistant is told" is built from the saved record by the same function classic uses for the model.
    const told = d.text().slice(d.text().indexOf('What the assistant is told right now'));
    assert.match(told, /Keep replies short and direct/);
    assert.match(told, /Do not use emoji/);
    assert.match(told, /Reply in Norwegian/);
    assert.match(told, /Prefer metric units\./);
    assert.deepEqual(d.requests.filter((r) => r.url.startsWith('/api/admin/')), []);
    assert.deepEqual(d.requests.map((r) => `${r.method} ${r.url}`), ['GET /api/account/instructions']);
    assert.equal(saveBtn(d).disabled, true, 'nothing to save yet');
    assert.doesNotMatch(d.text(), /not saved yet/);
  });
});

test('nothing set: the page says the assistant uses its own defaults', async () => {
  const { handler } = world({ rec: { text: '', style: 'default', advanced: ADV, language: '' } });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    assert.match(d.text(), /Nothing\. The assistant uses its own defaults/);
    assert.equal(textarea(d).value, '');
  });
});

test('editing shows an unsaved state, Save sends the whole record, and the page then shows what the server kept', async () => {
  const { handler, st } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.setValue(textarea(d), '  Prefer metric units. Use British spelling.  ');
    assert.match(d.text(), /changes that are not saved yet/);
    assert.equal(saveBtn(d).disabled, false);
    // The preview still shows what is saved, not the draft.
    assert.doesNotMatch(d.text().slice(d.text().indexOf('What the assistant is told right now')), /British spelling/);
    await d.click(radio(d, 'Answer style', 'Detailed'));
    await d.click(radio(d, 'Answer length', 'Short'));
    await d.setValue(d.q('input[placeholder="Match my message"]'), ' Swedish ');
    await d.click(saveBtn(d));
    await d.settle();
    assert.deepEqual(writes(d.requests).map((r) => r.body), [{ text: '  Prefer metric units. Use British spelling.  ', style: 'detailed', advanced: { ...ADV, length: 'short', emoji: 'none' }, language: 'Swedish' }]);
    assert.deepEqual(st.rec.text, 'Prefer metric units. Use British spelling.');
    // The text box now holds what the server kept (trimmed), the unsaved note is gone and the preview shows the saved words.
    assert.equal(textarea(d).value, 'Prefer metric units. Use British spelling.');
    assert.doesNotMatch(d.text(), /changes that are not saved yet/);
    assert.match(d.text(), /Saved\. New messages use these settings/);
    const told = d.text().slice(d.text().indexOf('What the assistant is told right now'));
    assert.match(told, /Be thorough/); assert.match(told, /Reply in Swedish/); assert.match(told, /British spelling/);
    assert.equal(saveBtn(d).disabled, true);
  });
});

test('Discard changes puts back exactly what is saved and sends nothing', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.setValue(textarea(d), 'something else');
    await d.click(radio(d, 'Answer style', 'Detailed'));
    await d.click(d.byText('button', 'Discard changes'));
    assert.equal(textarea(d).value, 'Prefer metric units.');
    assert.equal(radio(d, 'Answer style', 'Concise').getAttribute('aria-checked'), 'true');
    assert.deepEqual(writes(d.requests), []);
    assert.doesNotMatch(d.text(), /changes that are not saved yet/);
  });
});

test('"Put style back to default" resets the style and language but keeps the custom instructions text', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.click(d.byText('button', 'Put style back to default'));
    assert.equal(radio(d, 'Answer style', 'Default').getAttribute('aria-checked'), 'true');
    assert.equal(radio(d, 'Emoji', 'Auto').getAttribute('aria-checked'), 'true');
    assert.equal(d.q('input[placeholder="Match my message"]').value, '');
    assert.equal(textarea(d).value, 'Prefer metric units.');
    assert.deepEqual(writes(d.requests), [], 'a reset is a draft until Save');
    await d.click(saveBtn(d));
    await d.settle();
    assert.deepEqual(writes(d.requests).map((r) => r.body), [{ text: 'Prefer metric units.', style: 'default', advanced: ADV, language: '' }]);
  });
});

test('clearing the instructions and saving says that the assistant gets none', async () => {
  const { handler } = world({ rec: { text: 'Be brief.', style: 'default', advanced: ADV, language: '' } });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    await d.setValue(textarea(d), '');
    await d.click(saveBtn(d));
    await d.settle();
    assert.match(d.text(), /The assistant gets no custom instructions/);
    assert.match(d.text(), /Nothing\. The assistant uses its own defaults/);
  });
});

test('the text box stops at the limit the server states and shows the count', async () => {
  const { handler } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    assert.equal(textarea(d).getAttribute('maxlength'), '200');
    assert.match(d.text(), /20 of 200 characters/);
  });
});

test('a failed read says so plainly, keeps the page, and switches saving off so nothing can be overwritten', async () => {
  const { handler, st } = world({ failRead: true });
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    const t = d.text();
    assert.match(t, /could not be loaded/);
    assert.doesNotMatch(t, /\/api\/|500|failed:/);
    assert.equal(textarea(d).disabled, true);
    assert.equal(saveBtn(d).disabled, true);
    assert.ok(d.byText('button', 'Try again'));
    st.failRead = false;
    await d.click(d.byText('button', 'Try again'));
    await d.settle();
    assert.equal(textarea(d).value, 'Prefer metric units.');
    assert.equal(textarea(d).disabled, false);
    assert.doesNotMatch(d.text(), /could not be loaded/);
  });
});

test('a failed save says so plainly and keeps the draft, still marked unsaved', async () => {
  const { handler, st } = world();
  await withDom(server, { role: 'member', handler }, async (d) => {
    await mountPane(d);
    st.failWrite = true;
    await d.setValue(textarea(d), 'New rule');
    await d.click(saveBtn(d));
    await d.settle();
    const t = d.text();
    assert.match(t, /That did not save/);
    assert.doesNotMatch(t, /\/api\/|500|failed:/);
    assert.equal(textarea(d).value, 'New rule', 'the person\'s words are not lost');
    assert.match(t, /changes that are not saved yet/);
    assert.equal(st.rec.text, 'Prefer metric units.');
    // Try again after the server recovers.
    st.failWrite = false;
    await d.click(saveBtn(d));
    await d.settle();
    assert.equal(st.rec.text, 'New rule');
    assert.doesNotMatch(d.text(), /That did not save/);
  });
});

test('the Settings dialog lists the Response style page (id Assistant) for a member', async () => {
  const { handler } = world();
  await withDom(server, { hash: '#/settings/assistant', role: 'member', handler }, async (d) => {
    const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
    const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
    await d.mount(d.React.createElement(Host));
    await d.settle();
    assert.equal(d.q('[data-settings-page] h1')?.textContent.trim(), 'Response style', 'the page is named Response style on screen (#187)');
    assert.equal(d.q('[data-settings-page-btn="assistant"]')?.textContent.trim(), 'Response style');
    assert.match(d.text(), /Your own instructions/);
    assert.equal(textarea(d).value, 'Prefer metric units.');
    assert.deepEqual(d.requests.filter((r) => r.url.startsWith('/api/admin/')), []);
  });
});
