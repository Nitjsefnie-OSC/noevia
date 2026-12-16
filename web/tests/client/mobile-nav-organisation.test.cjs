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

test('the mobile bottom bar is Agents, Chat, Diary and More, one definition for every mode (L38 PR 4)', () => {
  const tabs = appShell.slice(appShell.indexOf('const PHONE_TABS = ['), appShell.indexOf('] as const;', appShell.indexOf('const PHONE_TABS = [')));
  assert.deepEqual([...tabs.matchAll(/surface: '([a-z]+)'/g)].map((m) => m[1]), ['agents', 'chat', 'diary'], 'the order of the desktop mode switch');
  assert.match(appShell, /data-phone-tab="more"/);
});

test('the mobile sidebar drops the surface links it duplicates from the bottom bar', () => {
  assert.match(appShell, /<RailList mode=\{railMode\}[^>]*rail=\{layout\.rail\}/, 'the phone sheet draws the same mode list as the desktop rail; the modes are the bottom bar');
  assert.doesNotMatch(appShell, /RailSections/);
});

test('More groups Projects under Workspace, and Models and the profile button under System', () => {
  const workspace = appShell.indexOf("{t('shell.more.workspace')}</div>");
  const projects = appShell.indexOf("go('projects'); setMoreOpen(false);");
  const app = appShell.indexOf("{t('shell.more.app')}</div>");
  const engine = appShell.indexOf("setMoreOpen(false); setEngineDrawerOpen(true);");
  const profile = appShell.indexOf('more-group more-account');
  assert.ok(workspace > 0 && app > 0, 'both group headings are there');
  assert.ok(workspace < projects && projects < app && app < engine && engine < profile, 'Workspace: Projects …, then System: Models, then the profile button (the one way to Settings)');
  assert.match(shellEn, /"shell\.more\.workspace": "Workspace"/);
  assert.match(shellEn, /"shell\.more\.app": "System"/);
});

test('the Settings page has a search field, and on a phone the list of pages is its own screen', () => {
  assert.match(settings, /type="search"\s+aria-label=\{t\('settings\.search'\)\}/);
  // As a page there is no close button to keep clear of: on a phone the list of pages is its own screen with the search at the top.
  assert.match(settings, /data-settings-search=""/);
  assert.match(settings, /const onList = isMobile && !resolved\.groupId;/);
  // One status region for a no-match search, in the page body (it replaces the page behind it).
  assert.match(settings, /const noMatch = Boolean\(query\.trim\(\)\) && matches\.length === 0;/);
  assert.match(settings, /<div role="status" data-testid="settings-no-match"/);
  assert.equal((settings.match(/t\('settings\.noMatch'\)/g) || []).length, 1, 'the no-match text is rendered once');
});

test('searching settings jumps the content to the first match when the open page is filtered out', () => {
  assert.match(settings, /onChange=\{\(e\) => searchFor\(e\.target\.value\)\}/);
  assert.match(settings, /openGroup\(found\[0\]\.groupId, found\[0\]\.groupId === 'accounts-ai' \? null : found\[0\]\.sectionId\)/);
});
