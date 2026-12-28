'use strict';
const srcPath = require('./src-path.cjs');
// "Show unfinished features" (docs/qa/v2-placeholder-audit-2026-11-29.md, v2-ia-proposal-2026-11-29.md):
// with the switch OFF (the default) nothing that looks real but does nothing is shown; with it ON the
// labelled previews return. The rules live in src/v2/lib/unfinished-model.ts (plain TypeScript, loaded
// directly); components are rendered through Vite's SSR pipeline where they can stand alone.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const ROOT = path.join(__dirname, '..', '..');
const V2 = srcPath('v2');
const read = (...p) => fs.readFileSync(path.join(V2, ...p), 'utf8');
const model = () => require(path.join(V2, 'lib', 'unfinished-model.ts'));

// ── 1. The switch ────────────────────────────────────────────────────────────────────────────

test('the switch defaults to OFF and only the stored text "true" turns it on', () => {
  const { parseShowUnfinished, SHOW_UNFINISHED_KEY } = model();
  assert.equal(SHOW_UNFINISHED_KEY, 'noevia.v2.showUnfinished');
  for (const raw of [null, undefined, '', 'false', '0', 'null', 'yes', '"true"']) assert.equal(parseShowUnfinished(raw), false, String(raw));
  assert.equal(parseShowUnfinished('true'), true);
});

test('the stored switch counts only for an administrator', () => {
  const { effectiveShowUnfinished } = model();
  assert.equal(effectiveShowUnfinished(true, true), true);
  assert.equal(effectiveShowUnfinished(true, false), false);
  assert.equal(effectiveShowUnfinished(false, true), false);
});

test('the hook is one small context hook that defaults to OFF, fed by one provider above the shell', () => {
  const hook = read('lib', 'unfinished.tsx');
  assert.match(hook, /createContext\(false\)/, 'a screen outside the provider sees OFF');
  assert.match(hook, /readPref<boolean>\(SHOW_UNFINISHED_PREF, false\)/, 'stored value defaults to false');
  assert.match(hook, /effectiveShowUnfinished\(stored, isAdmin\)/);
  assert.match(read('shell', 'SignedIn.tsx'), /<UnfinishedProvider>[\s\S]*<AppShell \/>/);
});

test('Settings has no Advanced or Features page; the toggle is on Layout, for administrators only (v2-feature-places.test.cjs renders it)', () => {
  const dialog = read('shell', 'SettingsPage.tsx');
  const pages = read('lib', 'settings-search.ts');
  assert.match(pages, /'Engine', 'Environments', 'Members', 'Backups', 'Web address', 'Service tokens'[^\]]*\] as const/);
  assert.match(pages, /export const SETTINGS_ADMIN_ONLY = \['Members', 'Service tokens', 'Backups', 'Web address', 'Agent'\] as const/);
  assert.match(dialog, /const ADMIN_ONLY = SETTINGS_ADMIN_ONLY;/);
  assert.match(dialog, /isAdmin \|\| !\(ADMIN_ONLY as readonly string\[\]\)\.includes\(c\)/);
  assert.match(dialog, /<LayoutPane layoutState=\{layoutState\} \/><UnfinishedRow \/>/);
});

// ── SSR helper: real v2 components, rendered with the providers a screen needs ──────────────

async function withV2(fn) {
  const { createServer } = require('./vite-ssr-server.cjs');
  const server = await createServer({ configFile: false, root: ROOT, server: { middlewareMode: true }, appType: 'custom', plugins: [(await import('@vitejs/plugin-react')).default()] });
  const { JSDOM } = require('jsdom');
  const dom = new JSDOM('<!doctype html><html><body></body></html>', { url: 'http://localhost/ui-v2.html' });
  dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  global.window = dom.window;
  global.document = dom.window.document;
  global.localStorage = dom.window.localStorage;
  Object.defineProperty(global, 'navigator', { value: dom.window.navigator, configurable: true, writable: true });
  try {
    const React = require('react');
    const { renderToStaticMarkup } = require('react-dom/server');
    const load = (p) => server.ssrLoadModule(p);
    const { UnfinishedOverride } = await load('/src/v2/lib/unfinished.tsx');
    const { ShellContext } = await load('/src/v2/shell/shell-context.tsx');
    const { TooltipProvider } = await load('/src/v2/components/ui/tooltip.tsx');
    const { SessionContext } = await load('/src/v2/data/session.tsx');
    const { ActiveTasksProvider } = await load('/src/v2/data/active-tasks.tsx');
    const { AgentsAvailabilityOverride } = await load('/src/v2/data/agents-availability.tsx');
    const user = { id: 'u1', username: 'tester', displayName: 'Tester', role: 'member', disabled: false, diaryEnabled: true };
    const shell = { isMobile: false, isTablet: false, inspectorOpen: false, setInspectorOpen() {}, openHistory() {}, openSettings() {}, layout: { modeSwitch: 'composer', suggestions: 'show', quickPills: 'show', inspector: 'auto', density: 'comfortable', rail: [] }, setLayout() {} };
    /** Renders `element` with the switch pinned ON or OFF. */
    const render = (element, unfinished, opts = {}) => renderToStaticMarkup(
      React.createElement(SessionContext.Provider, { value: { user: { ...user, ...opts.user }, signOut: async () => {} } },
        React.createElement(UnfinishedOverride, { value: unfinished },
          React.createElement(AgentsAvailabilityOverride, { value: { available: !!opts.agentsAvailable, settled: true } },
            React.createElement(ActiveTasksProvider, null,
              React.createElement(ShellContext.Provider, { value: { ...shell, ...opts.shell } },
                React.createElement(TooltipProvider, null, element)))))));
    return await fn({ React, load, render });
  } finally {
    delete global.window; delete global.document; delete global.localStorage; delete global.navigator;
    dom.window.close();
    await server.close();
  }
}
module.exports.withV2 = withV2;

// L38 PR 1: nothing with sample data is behind the switch any more (tests/client/v2-l38-fake-controls-removed.test.cjs); what it still gates is real beta work.
// ── 2. Shell: nav, pills, Chat home, composer menu, reduce motion ─────────────────────────────

test('surfaces with nothing real behind them are hidden, and a hidden surface falls back to Chat', () => {
  const { surfaceVisible, resolveSurface } = model();
  const off = { unfinished: false, agentsAvailable: false, isAdmin: false, diaryEnabled: true };
  assert.equal(surfaceVisible('agents', off), false, 'a member with no Agents backend does not see Agents');
  assert.equal(resolveSurface('agents', off), 'chat');
  assert.equal(surfaceVisible('agents', { ...off, agentsAvailable: true }), true, 'the backend answers');
  assert.equal(surfaceVisible('agents', { ...off, isAdmin: true }), false, 'an administrator alone does not get Agents: the server must say it is on for this account (L38-063)');
  assert.equal(surfaceVisible('agents', { ...off, unfinished: true }), false, 'the switch alone no longer opens an Agents page of sample data');
  assert.equal(surfaceVisible('diary', { ...off, diaryEnabled: false }), false, 'Diary switched off for the account');
  assert.equal(resolveSurface('diary', { ...off, diaryEnabled: false }), 'chat');
  assert.equal(surfaceVisible('diary', { ...off, diaryEnabled: false, unfinished: true }), true);
  for (const s of ['chat', 'projects', 'engine']) assert.equal(surfaceVisible(s, off), true, s);
  assert.equal(resolveSurface('engine', off), 'engine');
});

test('rail, mobile tabs and route use the same visibility rules, and a hidden deep link is rewritten to Chat', () => {
  const rail = read('shell', 'Rail.tsx');
  assert.doesNotMatch(rail, /surfaceVisible|quickActionVisible|rail\.scheduled/, 'no Scheduled row: it opened a page with no schedules');
  assert.match(rail, /onClick=\{\(\) => nav\('projects', p\.id\)\}/, 'a project row opens that project');
  const shell = read('shell', 'AppShell.tsx');
  assert.match(shell, /resolveSurface\(urlSurface, facts\)/);
  assert.match(read('shell', 'CommandPalette.tsx'), /filter\(\(id\) => surfaceVisible\(id, facts\)\)/, 'the search palette offers only the places this person can open');
  assert.match(shell, /PHONE_TABS\.find\(\(m\) => m\.mode === mode\)!\)\.filter\(\(m\) => surfaceVisible\(m\.surface, facts\) \|\| \(keepsPlace && m\.mode === AGENT_MODE\)\)/);
  assert.match(shell, /window\.location\.replace\('#\/chat'\)/);
});

test('top-bar pills: no Remote Browser pill anywhere; the one Engine pill is always drawn, whatever the switch or the engine says (L38 PR 3)', async () => {
  await withV2(async ({ React, load, render }) => {
    const { QuickToggles } = await load('/src/v2/components/QuickToggles.tsx');
    const off = render(React.createElement(QuickToggles), false);
    assert.doesNotMatch(off, /Remote Browser/);
    assert.match(off, /Engine|Models/, 'the Engine pill is the one way in: always drawn ("Models" on a phone)');
    const on = render(React.createElement(QuickToggles), true);
    assert.doesNotMatch(on, /Remote Browser/, 'the pill was a fake switch and a duplicate door');
    assert.match(on, /Engine|Models/);
  });
});

test('Chat home: generic starters only, with the switch on or off; there is no second Chat | Agent segment', () => {
  const chat = read('surfaces', 'Chat.tsx');
  assert.match(chat, /\{STARTERS\.map\(\(g\) => \{/);
  assert.doesNotMatch(chat, /SUGGESTIONS/);
  assert.doesNotMatch(chat, /ModeSegment|segmentInTopbar|layout\.modeSwitch/, 'no second Chat | Agent segment');
  const starters = chat.slice(chat.indexOf('export const STARTERS'), chat.indexOf('];', chat.indexOf('export const STARTERS')));
  assert.doesNotMatch(starters, /HomeLab|meals|Wi-Fi/);
});

test('composer: no + menu and no placeholder items, with the switch on or off; the Tools sheet links to the connections', async () => {
  const composer = read('components', 'Composer.tsx');
  assert.doesNotMatch(composer, /unfinished|DropdownMenu/);
  assert.doesNotMatch(composer, /From the vault|Project context|Not available in v2 yet|Connectors \(MCP\)|Open a project to add files/);
  assert.match(read('components', 'ToolsSheet.tsx'), /openSettings\('Integrations'\)[\s\S]*chat\.tools\.manage/);
  const dialog = read('shell', 'SettingsPage.tsx');
  // A named page that exists is the one shown (the address names it); anything else falls back to the first page.
  assert.match(dialog, /const resolved = resolveSettingsRoute\(slug, isAdmin, fragment\);/);
});

test('Settings: Reduce motion is a working switch (stored with the appearance, applied as data-motion), and Layout hides the agent pieces when OFF', () => {
  const dialog = read('shell', 'SettingsPage.tsx');
  assert.match(read('shell', 'MorePanes.tsx'), /<Switch aria-label=\{t\('settings\.motion\.title'\)\} checked=\{appearance\.reduceMotion\} onCheckedChange=\{\(v\) => setAppearance\(\{ \.\.\.appearance, reduceMotion: v \}\)\}/, 'in General');
  assert.match(read('shell', 'theme.ts'), /if \(appearance\.reduceMotion\) ds\.motion = 'reduce'; else delete ds\.motion;/);
  assert.match(fs.readFileSync(path.join(V2, 'tokens.css'), 'utf8'), /:root\[data-motion="reduce"\][\s\S]*--dur-fast: 0ms/);
  assert.doesNotMatch(dialog, /Agent workspace mode|AgentModePicker/, 'the workspace-mode picker went with the layouts it chose between (L38 PR 5)');
  assert.doesNotMatch(dialog, /Agent switcher/, 'the Chat | Agent switcher setting is gone');
  assert.match(read('shell', 'theme.ts'), /radius: 'default', reduceMotion: false,/, 'the default is off');
});

// ── 3. Agents ────────────────────────────────────────────────────────────────────────────────

const AGENTS_PLACEHOLDERS = [
  /Ask the always-on agent/, /Run this with/, /Sample access rules/, /Never in model context/, /Suggested connectors/, /Add an MCP server by URL/,
  /Scheduled routines/, /Subscriptions &amp; harnesses/, /Open in Remote Browser/, /Remote browser/, /Approve for me/, /Outputs/, /Sample tasks/, /Add a task/,
  /Invoice #1042/, /server-management/, /While you were away/, /HomeLab/, /Sample/, /Preview/,
];

test('Agents, backend OFF: Tasks and Access with the real parts only, with the switch off or on', async () => {
  await withV2(async ({ React, load, render }) => {
    const { AgentsSurface } = await load('/src/v2/surfaces/Agents.tsx');
    for (const unfinished of [false, true]) {
      const html = render(React.createElement(AgentsSurface), unfinished, { user: { role: 'admin' } });
      for (const re of AGENTS_PLACEHOLDERS) assert.doesNotMatch(html, re, `must not show ${re} (switch ${unfinished})`);
      assert.match(html, /All tasks/);
      assert.match(html, /What agents can use/);
      assert.match(html, /Code tasks/);
    }
  });
});

test('Agents Access tab: only the real tools, with the switch off or on', async () => {
  await withV2(async ({ React, load, render }) => {
    const { AccessTab } = await load('/src/v2/surfaces/Agents.tsx');
    for (const unfinished of [false, true]) {
      const html = render(React.createElement(AccessTab, {}), unfinished);
      assert.match(html, /Tools this account can use/);
      for (const re of [/Sample access rules/, /Never in model context/, /Subscriptions/, /Suggested connectors/, /MCP server URL/, /Chromium|Remote browser container/]) assert.doesNotMatch(html, re, `${re} (switch ${unfinished})`);
    }
  });
});

test('Agents Tasks tab: without the backend only the live code tasks show; there is no sample list, quick add or routines', async () => {
  await withV2(async ({ React, load, render }) => {
    const { TasksTab } = await load('/src/v2/surfaces/Agents.tsx');
    const props = { focus: null, live: false };
    for (const unfinished of [false, true]) {
      const html = render(React.createElement(TasksTab, { ...props, onOpenRun() {} }), unfinished);
      assert.match(html, /Code tasks/);
      for (const re of [/Sample tasks/, /Add a task/, /Scheduled routines/, /Overseer/]) assert.doesNotMatch(html, re, `${re} (switch ${unfinished})`);
    }
  });
});

test('Agents source: one home page whatever the switch says, Tasks and Access as plain pages, and the remote browser needs the server to say so', () => {
  const agents = read('surfaces', 'Agents.tsx');
  assert.doesNotMatch(agents, /layout\.agentMode|AGENT_TABS|StreamView|ConsoleView/);
  assert.match(agents, /if \(sub === 'tasks' \|\| sub === 'access'\)/);
  assert.match(agents, /const inspector = <Inspector/);
  assert.match(agents, /const remoteBrowser = useRemoteBrowserEnabled\(useAgentsAvailable\(\)\) === true/);
  assert.doesNotMatch(agents, /<Composer[ />]|onAddChannel|customChannels/);
});

test('Chat cards from the model: drawn and answered only with the generativeUi switch; with it off, their text (no front-end preview)', () => {
  const chat = read('surfaces', 'Chat.tsx');
  assert.match(chat, /if \(drawable && chat\.genUi\)/);
  assert.doesNotMatch(chat, /experimental preview|<GenUi[^>]*preview/);
  assert.match(chat, /data-genui="fallback"/);
  // #342: "unavailable" only for a card this page does not draw (switch off) and that has no text; never the old blanket placeholder.
  assert.match(chat, /t\(drawable && !chat\.genUi \? 'chat\.ui\.unavailable' : 'chat\.ui\.failed'\)/);
  assert.doesNotMatch(chat, /\{t\('chat\.ui\.unavailable'\)\}/);
});

// ── 4. Diary, Projects, Engine ───────────────────────────────────────────────────────────────

test('Diary: the real screen with the switch OFF or ON (no fake dots, months, privacy claims or unsaveable box); it reads the real months and writes through the Diary files', async () => {
  await withV2(async ({ React, load, render }) => {
    const { DiarySurface } = await load('/src/v2/surfaces/Diary.tsx');
    const opts = { shell: { inspectorOpen: true } };
    // Nobody has said yet whether the Diary is a conversation here: neither page is shown for a moment.
    const wait = render(React.createElement(DiarySurface), false, opts); assert.match(wait, /data-diary-wait/); assert.match(wait, /Reading your Diary/);
    // It isn't, as this browser remembers: the Diary's own page at once.
    (await load('/src/shared/safe-storage.ts')).safeLocal.set('noevia.v2.diary-talk', 'off'); (await load('/src/v2/data/diary-talk-switch.ts')).forgetTalkSwitch();
    for (const unfinished of [false, true]) {
      const html = render(React.createElement(DiarySurface), unfinished, opts);
      for (const re of [/Not saved: this preview/, /Agent read permission/, /Stored as/, /November 2026/, /entries<\/span>/, /has an entry/, /Reflect on this/, /Preview\./, /classic/i]) assert.doesNotMatch(html, re, `must not show ${re} (switch ${unfinished})`);
      assert.match(html, /Reading your Diary/);
      assert.match(html, /Write for another day/);
    }
  });
  const diary = read('surfaces', 'Diary.tsx');
  assert.match(diary, /fetchDiarySource\(\)/);
  assert.match(diary, /fetchDiaryMonth\(open\)/);
  assert.match(read('surfaces', 'DiaryEditor.tsx'), /writeFile\(/);
});

test('Projects: the Vault tab, its sample notes and the made-up proposed change are gone', () => {
  const projects = read('surfaces', 'Projects.tsx');
  assert.doesNotMatch(projects, /VAULT|Vault|useShowUnfinished|pickedView/);
});

test('Engine: usage, downloads, auto-tune and machines read the server with the switch OFF and ON alike (no sample numbers anywhere)', async () => {
  await withV2(async ({ React, load, render }) => {
    const { Downloads, AutoTune, Machines, Usage } = await load('/src/v2/surfaces/Engine.tsx');
    const sample = [/owner\/fast-9B-GGUF/, /owner\/chat-27B-GGUF/, /Search Hugging Face or paste a GGUF link/, /Cand 2/, /Start auto-tune/, /MODELHOST/, /4,812/, /6\.1 M/, /88%/, /Preview/];
    const tabs = [[Downloads, {}, /Reading downloads/], [AutoTune, { model: 'm' }, /Reading auto-tune status/], [Machines, {}, /Reading machines/], [Usage, {}, /Reading your usage/]];
    for (const [Tab, props, real] of tabs) {
      for (const unfinished of [false, true]) {
        const html = render(React.createElement(Tab, props), unfinished, { user: { role: 'admin' } });
        assert.match(html, real, `reads the server: ${real} (switch ${unfinished})`);
        for (const re of sample) assert.doesNotMatch(html, re, `no sample ${re} (switch ${unfinished})`);
      }
    }
  });
});

test('Engine wiring: the routes the classic Models page already uses', () => {
  const api = read('data', 'engine-api.ts');
  assert.match(api, /\/api\/model-manager\/downloads/);
  assert.match(api, /downloads\/\$\{encodeURIComponent\(id\)\}\/cancel/);
  assert.match(api, /\/api\/models\/autotune\?model=/);
  const engine = read('surfaces', 'Engine.tsx');
  assert.match(engine, /fetchUsage\(\)/);
  assert.match(engine, /fetchMachines\(\)/);
  assert.match(engine, /engine\.dl\.none/);
  assert.doesNotMatch(engine, /preview=|useShowUnfinished|data\/mock/, 'the Models page has no preview note and no sample data');
});

test('usage heat map: real days in, calendar-aligned levels out, no invented activity', () => {
  const { usageGrid, compactCount } = require(path.join(V2, 'data', 'usage-grid.ts'));
  assert.deepEqual(usageGrid([]).map((r) => r.length), [0, 0, 0, 0, 0, 0, 0], 'no days, no cells');
  // 2026-11-29 is a Sunday; the grid ends on it and later cells in that week stay empty (-1).
  const days = [{ day: '2026-11-24', replies: 0 }, { day: '2026-11-25', replies: 2 }, { day: '2026-11-26', replies: 8 }, { day: '2026-11-29', replies: 4 }];
  const grid = usageGrid(days, 2);
  assert.equal(grid.length, 7);
  assert.ok(grid.every((r) => r.length === 2));
  assert.equal(grid[0][1], 2, 'Sunday 29th: 4 of max 8 is level 2');
  assert.equal(grid[1][1], -1, 'Monday after the last day has no cell');
  assert.equal(grid[3][0], 1, 'Wednesday 25th: 2 of 8 is level 1');
  assert.equal(grid[4][0], 4, 'Thursday 26th is the busiest day');
  assert.equal(grid[2][0], 0, 'Tuesday 24th had no replies');
  assert.equal(compactCount(6_123_456), '6.1 M');
  assert.equal(compactCount(123), '123');
});

// ── 5. Connectors in Settings, and the pure-removal dedupes ───────────────────────────────────

test('Settings > Integrations lists Google Drive from GET /api/connectors', async () => {
  assert.match(read('data', 'connections-api.ts'), /call<\{ connectors\?: unknown \}>\('\/api\/connectors'\)/);
  // AI services (ChatGPT included) moved to Models & connections on 2026-12-01; Integrations points there.
  assert.match(read('shell', 'AccountsAiPane.tsx'), /<StorageSection[\s\S]*?\/>\s*<Later><DiaryKept \/><\/Later>\s*<ConnectorsSection \/>/);
  await withV2(async ({ React, load, render }) => {
    const { ConnectorsSection } = await load('/src/v2/shell/SettingsPanes.tsx');
    const html = render(React.createElement(ConnectorsSection), false);
    assert.match(html, /Google Drive/);
    assert.doesNotMatch(html, /Nextcloud/);
    assert.match(html, /Loading…/, 'nothing is shown as connected before the server answers');
    assert.doesNotMatch(html, /Connected/);
  });
});

test('dedupe: the Chat row goes while New chat is in the rail, the Feed tab carries no second needs-you counter, and the Remote Browser pill is gone', () => {
  const rail = read('shell', 'Rail.tsx');
  assert.doesNotMatch(rail, /hideChat|newChatShown/, 'there is no Chat row to dedupe any more: the rail has one New chat entry (L38 PR 3)');
  assert.doesNotMatch(read('surfaces', 'Agents.tsx'), /<TabsTrigger value="feed">/, 'the Feed tab is gone with the tabs (L38 PR 5)');
  assert.doesNotMatch(read('components', 'QuickToggles.tsx'), /Remote Browser|Globe|quickRemoteBrowser/);
});

test('whole shell, rendered: the rail offers only what is real, and the one top switch offers only what is real', async () => {
  await withV2(async ({ React, load, render }) => {
    const { AppShell } = await load('/src/v2/shell/AppShell.tsx');
    const { WorkspaceProvider } = await load('/src/v2/data/workspace.tsx');
    const shell = () => React.createElement(WorkspaceProvider, null, React.createElement(AppShell));
    const rail = (html) => { const i = html.indexOf('data-rail-mode'); return i < 0 ? '' : html.slice(i, html.indexOf('</nav>', i)); };
    const modes = (html) => [...html.matchAll(/<a[^>]*data-mode="(\w+)"/g)].map((m) => m[1]).filter((m) => m !== 'settings');
    // Classic mode: this checks which classic surfaces the rail offers. With no address, a person who can open Agents lands in Agent mode, whose rail is checked in v2-agent-rail.test.cjs.
    window.location.hash = '#/chat';
    // A member, no Agents backend, Diary off: only Chat, Projects and Engine, and no switch (one mode only).
    const memberHtml = render(shell(), false, { user: { role: 'member', diaryEnabled: false } });
    const member = rail(memberHtml);
    assert.match(member, /New chat/);
    for (const re of [/Scheduled/, /Daily brief/, /Agents/, /Diary/]) assert.doesNotMatch(member, re, `a member sees no ${re}`);
    assert.doesNotMatch(member, /Models/, 'the rail has no Models row: the Engine pill at the top right is the one way in (L38 PR 3)');
    assert.doesNotMatch(member, />Chat</, 'New chat is the one chat door in the rail');
    assert.deepEqual(modes(memberHtml), ['classic', 'make'], 'Chat and Make stay reachable in the top switch');
    // The same member once the Agents backend answers: the switch is Agents | Chat | Diary, in that order. The rail has no Agents or Diary row: the switch is the way in.
    const withBackendHtml = render(shell(), false, { user: { role: 'member', diaryEnabled: true }, agentsAvailable: true });
    assert.deepEqual(modes(withBackendHtml), ['agent', 'classic', 'diary', 'make']);
    for (const re of [/Agents/, /Daily brief/, /Diary/, /Scheduled/]) assert.doesNotMatch(rail(withBackendHtml), re, `the rail has no ${re} row`);
    // An administrator alone does not get Agents: the server has to say it is on for the account.
    assert.deepEqual(modes(render(shell(), false, { user: { role: 'admin' } })), ['classic', 'diary', 'make']);
    // Switch ON: the real beta piece comes back (Diary for an account that has it off), nothing with sample data.
    assert.deepEqual(modes(render(shell(), true, { user: { role: 'admin', diaryEnabled: false } })), ['classic', 'diary', 'make']);
    assert.deepEqual(modes(render(shell(), false, { user: { role: 'admin', diaryEnabled: false } })), ['classic', 'make'], 'Diary off for the account and the switch off: Chat and Make only');
    for (const re of [/Scheduled/, /Daily brief/]) assert.doesNotMatch(rail(render(shell(), true, { user: { role: 'admin' } })), re, `ON does not show ${re}`);
  });
});

// ── Retest 4 fixes: plain error text, unknown deep links ─────────────────────────────────────

test('plainError keeps a sentence for a person and hides route names and status text', () => {
  const { plainError } = require(path.join(V2, 'lib', 'errors.ts'));
  assert.equal(plainError(new Error('stub: /api/usage'), 'Fallback.'), 'Fallback.');
  assert.equal(plainError(new Error('HTTP 404'), 'Fallback.'), 'Fallback.');
  assert.equal(plainError(new Error('TypeError: x is undefined'), 'Fallback.'), 'Fallback.');
  assert.equal(plainError(new Error('x'.repeat(200)), 'Fallback.'), 'Fallback.');
  assert.equal(plainError('not an error', 'Fallback.'), 'Fallback.');
  assert.equal(plainError(new Error('Only an administrator can do this.'), 'Fallback.'), 'Only an administrator can do this.');
});

test('Engine, Diary and Projects read errors go through plainError, never the raw message', () => {
  for (const f of ['Engine.tsx', 'Diary.tsx', 'Projects.tsx']) {
    const src = read('surfaces', f);
    assert.match(src, /plainError\(/, f);
    assert.doesNotMatch(src, /e instanceof Error \? e\.message/, `${f} still shows a raw message`);
  }
});

test('an address that names no surface (#/vault) is rewritten to #/chat', () => {
  assert.match(read('shell', 'routes.ts'), /export function hashIsUnknownSurface/);
  assert.match(read('shell', 'AppShell.tsx'), /hashIsUnknownSurface\(\)\) window\.location\.replace\('#\/chat'\)/);
});

// ── Review fixes: auto-tune contract, polling recovery, cancel guard ─────────────────────────

test('parseAutotune reads the classic job shape: models, steps under phases, other-model job', () => {
  const { parseAutotune } = require(path.join(V2, 'data', 'autotune-parse.ts'));
  const v = parseAutotune({
    job: { model: 'A', status: 'passed', phase: 'done', models: [
      { model: 'A', status: 'passed', phases: [{ id: 'p1', label: 'Probe', status: 'done', steps: [{ id: 's1', label: 'Load', status: 'done' }, { id: 's2', label: 'Speed', status: 'done' }] }] },
      { model: 'A-long', base: 'A', status: 'passed', phases: [{ id: 'p2', label: 'Long', status: 'done', steps: [{ id: 's3', label: 'Context', status: 'done' }] }] },
    ] },
    history: [{ at: 5, specLabel: 'Draft', generation: 31.5 }],
  });
  assert.equal(v.job.status, 'passed');
  assert.deepEqual(v.job.models, [{ model: 'A', base: '' }, { model: 'A-long', base: 'A' }]);
  assert.deepEqual(v.job.steps.map((s) => s.label), ['Load', 'Speed', 'Context']);
  assert.equal(v.history[0].generation, 31.5);
  // old shape: top-level steps, no models
  const old = parseAutotune({ job: { model: 'B', status: 'running', steps: [{ label: 'One', status: 'running' }] } });
  assert.equal(old.job.models.length, 0);
  assert.equal(old.job.steps[0].label, 'One');
  assert.equal(parseAutotune({}).job, null);
  assert.equal(parseAutotune({ job: 'nope', history: 3 }).job, null);
});

test('Auto-tune status words: passed = Finished, interrupted = Interrupted; another model\'s job is not shown as this one', () => {
  const engineSrc = read('surfaces', 'Engine.tsx');
  const tuneSrc = read('surfaces', 'EngineAutoTune.tsx');
  assert.match(tuneSrc, /status === 'passed'[\s\S]*?t\('engine\.tune\.finished'\)/);
  assert.match(tuneSrc, /'interrupted'[\s\S]*?t\('engine\.tune\.interrupted'\)/);
  assert.match(tuneSrc, /m\.model === model \|\| m\.base === model/);
  assert.match(tuneSrc, /engine\.tune\.otherModel/);
  assert.match(engineSrc, /<RealAutoTune key=\{model\}/, 'a late model change re-reads');
});

test('a failed poll keeps the last good data and retries; an access error does not retry', () => {
  const src = read('surfaces', 'Engine.tsx');
  const poll = read('data', 'poll.ts');
  assert.match(src, /if \(error && !jobs\) return/);
  assert.match(src, /if \(error && !data\) return/);
  assert.match(poll, /failures <= ONE_SHOT_RETRIES\) later\(retryDelay\(pollMs, failures, keepRetrying\)\)/, 'a one-shot read retries a few times, a dashboard poll keeps going (back-off in retryDelay)');
  assert.match(poll, /code === 401 \|\| code === 403\) return/, 'an access error does not retry');
});

test('Cancel download is disabled while a cancel is in flight; job errors go through plainError or plain copy; Diary clears its error per month', () => {
  const src = read('surfaces', 'Engine.tsx');
  const tuneSrc = read('surfaces', 'EngineAutoTune.tsx');
  assert.match(src, /disabled=\{cancelling !== null\}/);
  assert.match(src, /plainError\(new Error\(j\.error\)|t\(downloadErrorKey\(j\.error\)\)/);
  assert.match(tuneSrc, /t\('engine\.tune\.problem'\)/);
  assert.match(read('surfaces', 'Diary.tsx'), /setDays\(null\);\s*setMonthError\(''\);/, 'a month change clears only the month error, not the month-list error');
});

test('compactCount never prints 1000.0 K and the shell fixes an unknown hash typed into an open tab', () => {
  const { compactCount } = require(path.join(V2, 'data', 'usage-grid.ts'));
  assert.equal(compactCount(999_999), '1.0 M');
  assert.equal(compactCount(12_345), '12.3 K');
  assert.equal(compactCount(9_999), '9999');
  assert.match(read('shell', 'AppShell.tsx'), /addEventListener\('hashchange', fix\)/);
});

test('members get a read-only Models page: Models, their own Connections and Usage; administrators keep every area', () => {
  const src = read('surfaces', 'Engine.tsx');
  assert.match(src, /MEMBER_ENGINE_TABS = \['models', 'live', 'connections', 'usage'\]/);
  assert.match(src, /const \[getOpen, setGetOpen\] = useState\(\(\) => isAdmin && initialFocus === 'get'\);/);
  assert.match(src, /const \[tuneOpen, setTuneOpen\] = useState\(\(\) => isAdmin && initialFocus === 'autotune'\);/);
  assert.match(src, /const \[memoryOpen, setMemoryOpen\] = useState\(\(\) => isAdmin && initialFocus === 'memory'\);/);
  assert.match(src, /\{isAdmin && getOpen && \(/);
  assert.match(src, /engine\.memberNote/);
  assert.doesNotMatch(src, /ClassicModelsLink|href="\/models"/, 'no link to the classic Models page');
  assert.match(src, /session \? session\.user\.role === 'admin' : false/, 'no session = member, the safe side');
});
