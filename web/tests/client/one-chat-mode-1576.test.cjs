// #1576: one chat surface. Task (internal id 'codeTask') is a per-send composer choice offered only to
// an administrator with the codeHarness feature; nobody else sees a Task option, a free-chat hint or a
// fallback caption. The project-level "Available in" (modes) switch is gone, and the Code sidebar's
// "New task" opens a project chat with Task preselected. Renders the real components through Vite's
// SSR pipeline (effects do not run under SSR), plus source pins for the App wiring.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '../..');
test('every catalogue carries the New task picker strings, translated outside English, and none keeps the removed mode keys', async () => {
  const { createServer } = require('./vite-ssr-server.cjs');
  const server = await createServer({ configFile: false, root, server: { middlewareMode: true }, appType: 'custom' });
  try {
    const FILES = { 'en-GB': 'EN_GB', 'de-DE': 'DE_DE', 'es-ES': 'ES_ES', 'fr-FR': 'FR_FR', 'it-IT': 'IT_IT', 'nb-NO': 'NB_NO', 'nl-NL': 'NL_NL', 'pt-BR': 'PT_BR', 'sv-SE': 'SV_SE' };
    const en = (await server.ssrLoadModule('/src/shared/i18n/en-GB.ts')).EN_GB;
    for (const [locale, name] of Object.entries(FILES)) {
      const cat = (await server.ssrLoadModule(`/src/shared/i18n/${locale}.ts`))[name];
      for (const key of ['code.picker.taskTitle', 'code.picker.taskBody', 'code.picker.startTask', 'code.picker.startTaskIn', 'code.picker.taskNoProjects']) {
        assert.ok(cat[key] && cat[key].trim(), `${locale} ${key}`);
        if (locale !== 'en-GB') assert.notEqual(cat[key], en[key], `${locale} ${key} is translated`);
      }
      assert.match(cat['code.picker.startTaskIn'], /\{name\}/, `${locale} names the project`);
      for (const gone of ['projects.edit.availableIn', 'projects.edit.modesHint', 'projects.edit.chooseMode', 'projects.view.chatDisabled', 'code.picker.open']) assert.equal(cat[gone], undefined, `${locale} ${gone}`);
    }
  } finally {
    await server.close();
  }
});

