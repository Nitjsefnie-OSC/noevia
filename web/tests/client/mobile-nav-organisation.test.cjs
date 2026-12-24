'use strict';
// Mobile navigation organisation: the bottom bar owns Agents, Chat, Diary and Settings; each of the first three has a menu under its page, with
// the same list as the computer's second menu; the Settings dialog has a search field, and on a phone its page chooser keeps clear of the close button.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const read = (p) => fs.readFileSync(path.join(__dirname, '../../src', p), 'utf8');
const appShell = read('v2/shell/AppShell.tsx');
const settings = read('v2/shell/SettingsPage.tsx');
const agents = read('v2/surfaces/Agents.tsx');

test('the mobile bottom bar is Agents, Chat, Code, Diary and Settings, one definition for every mode (L38 PR 4)', () => {
  const tabs = appShell.slice(appShell.indexOf('const PHONE_TABS = ['), appShell.indexOf('] as const;', appShell.indexOf('const PHONE_TABS = [')));
  assert.deepEqual([...tabs.matchAll(/surface: '([a-z]+)'/g)].map((m) => m[1]), ['agents', 'chat', 'code', 'diary'], 'the order of the desktop mode switch');
  assert.match(appShell, /data-phone-tab="settings"/);
});

test("the phone's menu draws the same mode list as the computer's second menu", () => {
  const menu = read('v2/shell/PhoneMenu.tsx');
  assert.match(menu, /<RailPrimary mode=\{mode\}/);
  assert.match(menu, /<RailList mode=\{mode\}[^>]*rail=\{rail\}/);
  assert.doesNotMatch(appShell, /RailSections|SheetContent side="left"/);
});

test('the Settings page has a search field, and on a phone the list of pages is its own screen', () => {
  assert.match(settings, /type="search"\s+aria-label=\{t\('settings\.search'\)\}/);
  // As a page there is no close button to keep clear of: on a phone the list of pages is its own screen with the search at the top.
  assert.match(settings, /data-settings-search=""/);
  assert.match(settings, /const onList = isMobile && !resolved\.groupId;/);
  // One status region for a no-match search, in the page body (it replaces the page behind it).
  assert.match(settings, /const noMatch = Boolean\(query\.trim\(\)\) && \(isMobile \? matches\.length : pageMatches\.length\) === 0;/);
  assert.match(settings, /<div role="status" data-testid="settings-no-match"/);
  assert.equal((settings.match(/t\('settings\.noMatch'\)/g) || []).length, 1, 'the no-match text is rendered once');
});

test('searching settings jumps the content to the first match when the open page is filtered out', () => {
  assert.match(settings, /onChange=\{\(e\) => searchFor\(e\.target\.value\)\}/);
  assert.match(settings, /const here = found\.find\(\(m\) => m\.page === view\.page\);\s+if \(best && \(!here \|\| \(!here\.byName && found\.some\(\(m\) => m\.byName\)\)\)\) openPage\(best\);/);
});
