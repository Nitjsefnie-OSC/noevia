'use strict';
// The names of the server's switches in Settings (live check, 24 Dec 2026): the page never loaded the dictionary they were in, so they stayed English in every
// language. Now they are among the page's own words. A switch or a reason this build doesn't know keeps the server's.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const LANGS = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];

test('every switch has a name in all nine languages', async () => {
  const { FEATURE_HOMES } = await server.ssrLoadModule('/src/v2/lib/feature-places.ts');
  const words = {};
  for (const l of LANGS) words[l] = Object.values(await server.ssrLoadModule(`/src/v2/i18n/settings/${l}.ts`))[0];
  for (const name of Object.keys(FEATURE_HOMES)) for (const l of LANGS) assert.ok(words[l][`settings.switchName.${name}`], `${l} ${name}`);
  for (const l of LANGS.slice(1)) {
    const same = Object.keys(FEATURE_HOMES).filter((n) => words[l][`settings.switchName.${n}`] === words['en-GB'][`settings.switchName.${n}`]);
    assert.ok(same.length <= 2, `${l}: left in English: ${same.join(', ')}`);
  }
});

test('the key Novie needs is named by the button that makes it, in all nine languages', async () => {
  for (const l of LANGS) {
    const [diary, account] = await Promise.all(['diary', 'account'].map(async (a) => Object.values(await server.ssrLoadModule(`/src/v2/i18n/${a}/${l}.ts`))[0]));
    const button = account['account.serviceTokens.presetDiaryBridge'];
    assert.ok(button && diary['diary.novie.needsKey'].includes(button), `${l}: ${diary['diary.novie.needsKey']}`);
  }
});

test('on the page they are in his language, and so is why one cannot be used', async () => {
  const feature = (name, more = {}) => ({ name, id: name, label: `Server ${name}`, description: 'Server words.', enabled: true, locked: false, unavailable: null, pendingRestart: false, ...more });
  const list = [feature('codeMerge'), feature('executorGuard'), feature('codePipeline', { enabled: true, unavailable: 'Server reason.', unavailableId: 'codeSandbox' }), feature('plannerReview', { unavailable: 'Something new.', unavailableId: 'newReason' })];
  await withDom(server, { language: 'de-DE' }, async (d) => {
    const { FeatureRows } = await d.ssr('/src/v2/shell/FeatureRows.tsx');
    const { switchName } = await d.ssr('/src/v2/data/server-switches.ts');
    const { FEATURE_HOMES } = await d.ssr('/src/v2/lib/feature-places.ts');
    const place = FEATURE_HOMES.codeMerge.place; // wherever that page is by then
    for (const f of list) assert.equal(FEATURE_HOMES[f.name].place, place, `${f.name} is on the same page`);
    await d.mount(d.React.createElement(FeatureRows, { place, from: { list, failed: false, busy: '', problem: null, load() {}, toggle: async () => {} } }));
    const name = (n) => d.q(`[data-feature-switch="${n}"]`)?.getAttribute('aria-label') ?? '';
    await d.waitFor(() => /zusammenführen/.test(name('codeMerge')), { what: 'the German name' });
    assert.match(name('executorGuard'), /Wächter/);
    assert.doesNotMatch(d.text(), /Server codeMerge|Server executorGuard|Server reason/);
    assert.match(d.text(), /Something new\./, 'an unknown reason stays readable');
    assert.equal(switchName({ name: 'fromTomorrow', label: 'From tomorrow' }), 'From tomorrow');
  });
});
