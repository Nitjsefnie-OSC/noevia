'use strict';
// Follow-up to Settings consolidation: stale top-level Settings paths ("Settings › Features",
// "Settings, under Security", "Settings, Devices") must point to the consolidated Settings groups
// (Settings > System > Features/Devices, Settings > Accounts & AI > Your Noevia account) across all locales.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('Settings path strings point to consolidated Settings groups in en-GB', async () => {
  const { EN_GB_AGENTS } = await server.ssrLoadModule('/src/v2/i18n/agents/en-GB.ts');
  const { EN_GB_AUTH } = await server.ssrLoadModule('/src/v2/i18n/auth/en-GB.ts');
  const { EN_GB_DIARY } = await server.ssrLoadModule('/src/v2/i18n/diary/en-GB.ts');

  assert.match(EN_GB_AGENTS['agents.off.admin'], /Settings › System › Features/);
  assert.doesNotMatch(EN_GB_AUTH['auth.invite.afterNote'], /under Security/i);
  assert.match(EN_GB_AUTH['auth.invite.afterNote'], /Settings > Accounts & AI/);
  assert.match(EN_GB_DIARY['diary.sh.makeOne'], /Settings > System > Devices/);
  assert.match(EN_GB_DIARY['diary.sh.alsoUse'], /Settings > System > Devices/);
});
