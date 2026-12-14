// #3867: the send time and the user's zone the client puts on a chat turn, and the per-message time
// kept in the history the model replays. Fixed clock, synthetic data only.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');

async function withSsr(run) {
  const { createServer } = require('./vite-ssr-server.cjs');
  const server = await createServer({
    configFile: false, root: path.resolve(__dirname, '../..'), server: { middlewareMode: true }, appType: 'custom',
    plugins: [(await import('@vitejs/plugin-react')).default()],
  });
  try { await run(server); } finally { await server.close(); }
}

const AT = 1797240063000; // 2026-12-14T09:21:03Z

test('the turn carries its send time and the zone the browser names', async () => {
  await withSsr(async (server) => {
    const { clientTimeFields } = await server.ssrLoadModule('/src/shared/turn-time.ts');
    assert.deepEqual(clientTimeFields(AT, 'America/New_York'), { clientSentAt: AT, clientTimeZone: 'America/New_York' });
    assert.deepEqual(clientTimeFields(AT, ''), { clientSentAt: AT }, 'no zone: the server uses its own');
    assert.deepEqual(clientTimeFields(AT), { clientSentAt: AT, clientTimeZone: Intl.DateTimeFormat().resolvedOptions().timeZone }, 'default: the browser zone');
    const realNow = Date.now;
    Date.now = () => AT + 5;
    try { assert.equal(clientTimeFields(undefined, 'UTC').clientSentAt, AT + 5, 'no message time: now'); } finally { Date.now = realNow; }
  });
});

test('the history the model replays keeps each message time', async () => {
  await withSsr(async (server) => {
    const { modelHistory } = await server.ssrLoadModule('/src/shared/applied-writes.ts');
    const out = modelHistory([
      { id: 'a', role: 'user', content: 'hi', at: AT },
      { id: 'b', role: 'assistant', content: 'hello', at: AT + 30000 },
      { id: 'c', role: 'user', content: 'old chat, no time' },
      { id: 'd', role: 'user', content: 'bad time', at: -4 },
    ]);
    assert.deepEqual(out, [
      { role: 'user', content: 'hi', at: AT },
      { role: 'assistant', content: 'hello', at: AT + 30000 },
      { role: 'user', content: 'old chat, no time' },
      { role: 'user', content: 'bad time' },
    ]);
  });
});
