'use strict';
// Mobile navigation organisation: the bottom bar owns Chat, Agents, Diary and More; the mobile sidebar keeps
// only quick actions and chats; More groups Projects (and Spaces, Assistants, Engine) under Workspace and Settings
// under App; the Settings dialog has a search field, and on a phone its page chooser keeps clear of the close button.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const read = (p) => fs.readFileSync(path.join(__dirname, '../../src', p), 'utf8');
const appShell = read('v2/shell/AppShell.tsx');
const settings = read('v2/shell/SettingsPage.tsx');
const agents = read('v2/surfaces/Agents.tsx');
const shellEn = read('v2/i18n/shell/en-GB.ts');

test('the mobile bottom bar is Chat, Agents, Diary and More', () => {
  assert.match(appShell, /const TABS: Surface\[\] = \['chat', 'agents', 'diary'\]/);
  assert.match(appShell, /const MORE_SURFACES: Surface\[\] = \['projects', /);
});

test('the mobile sidebar drops the surface links it duplicates from the bottom bar', () => {
  assert.match(appShell, /rail=\{layout\.rail\.filter\(\(e\) => e\.id !== 'surfaces'\)\}/);
});

test('More groups Projects under Workspace, and Models and Settings under System', () => {
  const workspace = appShell.indexOf("{t('shell.more.workspace')}</div>");
  const projects = appShell.indexOf("go('projects'); setMoreOpen(false);");
  const app = appShell.indexOf("{t('shell.more.app')}</div>");
  const engine = appShell.indexOf("go('engine'); setMoreOpen(false);");
  const settingsButton = appShell.indexOf('setMoreOpen(false); openSettingsPage();');
  assert.ok(workspace > 0 && app > 0, 'both group headings are there');
  assert.ok(workspace < projects && projects < app && app < engine && engine < settingsButton, 'Workspace: Projects …, then System: … Models, Settings');
  assert.match(shellEn, /"shell\.more\.workspace": "Workspace"/);
  assert.match(shellEn, /"shell\.more\.app": "System"/);
});

test('the Settings page has a search field, and on a phone the list of pages is its own screen', () => {
  assert.match(settings, /type="search"\s+aria-label=\{t\('settings\.search'\)\}/);
  // As a page there is no close button to keep clear of: on a phone the list of pages is its own screen with the search at the top.
  assert.match(settings, /data-settings-search=""/);
  assert.match(settings, /const onList = isMobile && !named;/);
  // One status region for a no-match search, in the page body (it replaces the page behind it).
  assert.match(settings, /const noMatch = !!query\.trim\(\) && matches\.length === 0;/);
  assert.match(settings, /<div role="status" data-testid="settings-no-match"/);
  assert.equal((settings.match(/t\('settings\.noMatch'\)/g) || []).length, 1, 'the no-match text is rendered once');
});

test('the Agents tab row scrolls rather than running off a narrow screen', () => {
  assert.match(agents, /<TabsList className="max-w-full overflow-x-auto">/);
});

test('searching settings jumps the content to the first match when the open page is filtered out', () => {
  assert.match(settings, /onChange=\{\(e\) => searchFor\(e\.target\.value\)\}/);
  assert.match(settings, /if \(!isMobile && next\.trim\(\) && found\.length && !found\.some\(\(m\) => m\.id === cat\)\) setCat\(found\[0\]\.id/);
});
