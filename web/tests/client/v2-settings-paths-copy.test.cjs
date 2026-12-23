'use strict';
// Follow-up to Settings consolidation: stale top-level Settings paths ("Settings › Features",
// "Settings, under Security", "Settings, Devices") must point to the consolidated Settings groups
// using the consistent › breadcrumb separator across all locales.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer } = require('./v2-dom-harness.cjs');

const LOCALES = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('Settings path strings use consolidated groups and consistent › separator across all locales', async () => {
  const { EN_GB_AGENTS } = await server.ssrLoadModule('/src/v2/i18n/agents/en-GB.ts');
  const { EN_GB_AUTH } = await server.ssrLoadModule('/src/v2/i18n/auth/en-GB.ts');
  const { EN_GB_DIARY } = await server.ssrLoadModule('/src/v2/i18n/diary/en-GB.ts');

  // Agents is no switch in Settings (it never was on the page "Features" this text pointed to), so the text sends nobody there.
  assert.doesNotMatch(EN_GB_AGENTS['agents.off.admin'], /›|Features/);
  assert.doesNotMatch(EN_GB_AUTH['auth.invite.afterNote'], /under Security/i);
  assert.match(EN_GB_AUTH['auth.invite.afterNote'], /Settings › Accounts & AI/);
  assert.match(EN_GB_DIARY['diary.sh.makeOne'], /Settings › System › Devices/);
  assert.match(EN_GB_DIARY['diary.sh.alsoUse'], /Settings › System › Devices/);

  for (const loc of LOCALES) {
    const authMod = await server.ssrLoadModule(`/src/v2/i18n/auth/${loc}.ts`);
    const diaryMod = await server.ssrLoadModule(`/src/v2/i18n/diary/${loc}.ts`);
    const authDict = Object.values(authMod).find((v) => v && typeof v === 'object');
    const diaryDict = Object.values(diaryMod).find((v) => v && typeof v === 'object');
    for (const [key, val] of [
      ['auth.invite.afterNote', authDict['auth.invite.afterNote']],
      ['diary.sh.makeOne', diaryDict['diary.sh.makeOne']],
      ['diary.sh.alsoUse', diaryDict['diary.sh.alsoUse']],
    ]) {
      assert.ok(val && val.includes('›'), `${loc} ${key} must use › separator: ${val}`);
      assert.ok(!val.includes(' > '), `${loc} ${key} must not use > separator: ${val}`);
    }
  }
});
