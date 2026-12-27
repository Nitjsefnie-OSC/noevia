'use strict';
const srcPath = require('./src-path.cjs');
// Noevia UI v2 Phase 1 shell (src/v2): locked token contract and the ⚙ anti-bug lint rules from
// OPUS-DESIGN-SPEC §2 and §6.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const ROOT = path.join(__dirname, '..', '..');
const V2 = srcPath('v2');
const LINT = path.join(ROOT, 'scripts', 'lint-v2.cjs');
const tokens = fs.readFileSync(path.join(V2, 'tokens.css'), 'utf8');

function block(selector) {
  const i = tokens.indexOf(`${selector} {`);
  assert.ok(i >= 0, `missing ${selector} block`);
  return tokens.slice(i, tokens.indexOf('}', i));
}
const value = (css, name) => {
  const m = new RegExp(`${name}:\\s*(#[0-9a-f]{6})\\b`, 'i').exec(css);
  assert.ok(m, `missing ${name}`);
  return m[1];
};
function luminance(hex) {
  const c = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255)
    .map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
}
const contrast = (a, b) => {
  const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
};

test('tokens.css holds the locked canvas and burgundy accent for both themes', () => {
  const dark = block('[data-theme="dark"]');
  const light = block('[data-theme="light"]');
  assert.equal(value(dark, '--bg').toLowerCase(), '#000000');
  assert.equal(value(light, '--bg').toLowerCase(), '#faf9f5');
  assert.equal(value(dark, '--accent').toLowerCase(), '#d97a8b');
  assert.equal(value(light, '--accent').toLowerCase(), '#8a2a3b');
});

test('text tokens meet the contrast floors on the canvas in both themes', () => {
  for (const sel of ['[data-theme="dark"]', '[data-theme="light"]']) {
    const css = block(sel);
    const bg = value(css, '--bg');
    assert.ok(contrast(value(css, '--text'), bg) >= 7, `${sel} --text`);
    assert.ok(contrast(value(css, '--text-muted'), bg) >= 4.5, `${sel} --text-muted`);
    assert.ok(contrast(value(css, '--text-subtle'), bg) >= 4.5, `${sel} --text-subtle`);
    assert.ok(contrast(value(css, '--border-strong'), bg) >= 3, `${sel} --border-strong`);
  }
});

test('exactly three elevation steps, and blur only in the one glass recipe and on the bars that a page runs on beneath', () => {
  const shadows = new Set([...tokens.matchAll(/--shadow-([a-z]+):/g)].map((m) => m[1]));
  assert.deepEqual([...shadows].sort(), ['overlay', 'raised']); // plus the implicit none
  const plain = tokens.replace(/\/\*[\s\S]*?\*\//g, '');
  // A rule that only takes the blur away is none.
  const blurring = [...plain.matchAll(/([^{}]+)\{([^{}]*)\}/g)].filter((m) => /backdrop-filter:(?!\s*none)|blur\(/.test(m[2])).map((m) => m[1].trim()); assert.ok(blurring.length >= 6);
  for (const sel of blurring) assert.match(sel, /\.nv-glass$|^\.glass-mini:not\(\[data-t="off"\]\) em$|^& :is\(\.top, \.tabbar, \.run-foot, [^{]*\)$|^& :is\(\.side-scroll \.side-label, \.side-archive\)$|^& \.nv-float (?::is\(\[data-slot|:has)|^& \.nv-float(?::has|$| \[data-slot="dialog-close-pin"\] > :not\(:hover\))|^:root:root:root:root:root :is\(\.top, /, `${sel} may not blur`); // the recipe, and its little picture in Settings
});

test('lint:v2 passes on the shell', () => {
  const r = spawnSync(process.execPath, [LINT, V2], { encoding: 'utf8' });
  assert.equal(r.status, 0, r.stderr);
});

test('lint:v2 rejects literals, z-index, hand-rolled overlays and glass', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'lint-v2-'));
  fs.writeFileSync(path.join(dir, 'tokens.css'), ':root { --bg: #151515; }\n');
  fs.writeFileSync(path.join(dir, 'Bad.tsx'), [
    "export const A = () => <div className=\"fixed z-50 bg-[#ff0000] w-[13px] backdrop-blur-md transition-all h-screen\" />;",
    "const s = { color: '#ffffff' };",
    "import { createPortal } from 'react-dom';",
  ].join('\n'));
  const r = spawnSync(process.execPath, [LINT, dir], { encoding: 'utf8' });
  assert.equal(r.status, 1);
  for (const rule of ['tokens-only', 'z-index', 'overlay', 'arbitrary-value', 'glass', 'transition-all', '100vh']) {
    assert.match(r.stderr, new RegExp(`\\b${rule}\\b`), `expected ${rule}`);
  }
  fs.rmSync(dir, { recursive: true, force: true });
});

test('the classic client is gone: no classic entry, config or page is left, and src holds only v2 and shared', () => {
  for (const gone of ['vite.config.ts', 'index.html', 'src/App.tsx', 'src/main.tsx', 'src/components', 'src/styles', 'public/theme.js']) {
    assert.equal(fs.existsSync(path.join(ROOT, gone)), false, `${gone} was removed with the classic UI`);
  }
  assert.deepEqual(fs.readdirSync(path.join(ROOT, 'src')).sort(), ['global.d.ts', 'shared', 'v2']);
});

test('the five core surfaces, the server-gated ones (Spaces, Assistants, AI), and the mobile tab bar are fixed', () => {
  const routes = fs.readFileSync(path.join(V2, 'shell', 'routes.ts'), 'utf8');
  assert.match(routes, /\['chat', 'agents', 'projects', 'diary', 'engine', 'spaces', 'assistants', 'ai', 'make', 'settings', 'code', 'waiting'\]/);
  const shell = fs.readFileSync(path.join(V2, 'shell', 'AppShell.tsx'), 'utf8');
  // Mobile bottom bar: Agents, Chat, Diary and Settings, the same in every mode; every other page is in a tab's menu or in Settings.
  assert.match(shell, /const PHONE_TABS = \[/);
  assert.match(shell, /data-phone-tab="settings"/);
});

test('Diary carries no model chip or agent chrome', () => {
  const diary = fs.readFileSync(path.join(V2, 'surfaces', 'Diary.tsx'), 'utf8') + fs.readFileSync(path.join(V2, 'surfaces', 'DiaryEditor.tsx'), 'utf8');
  assert.doesNotMatch(diary, /ModelPicker|Composer|StatusDot/);
  assert.match(diary, /diary\.ed\.saveEntry/, 'the entry editor has its Save button (its words are in the diary catalogue)');
});

test('every curated preset has a dark and a light palette that meets the contrast floors', () => {
  const themeTs = fs.readFileSync(path.join(V2, 'shell', 'theme.ts'), 'utf8');
  const presetList = themeTs.slice(themeTs.indexOf('export const PRESETS'), themeTs.indexOf('] as const;', themeTs.indexOf('export const PRESETS')));
  const ids = [...presetList.matchAll(/id: '([a-z]+)'/g)].map((m) => m[1]);
  assert.ok(ids.length >= 10, `expected at least 10 presets, got ${ids.length}`);
  assert.equal(ids[0], 'burgundy', 'Noevia Burgundy stays the default');
  for (const id of ids.slice(1)) {
    for (const mode of ['dark', 'light']) {
      const sel = `[data-theme="${mode}"][data-preset="${id}"]`;
      const css = block(sel);
      const bg = value(css, '--bg');
      assert.ok(contrast(value(css, '--text'), bg) >= 7, `${sel} --text`);
      assert.ok(contrast(value(css, '--text-muted'), bg) >= 4.5, `${sel} --text-muted`);
      assert.ok(contrast(value(css, '--text-subtle'), bg) >= 4.5, `${sel} --text-subtle`);
      assert.ok(contrast(value(css, '--border-strong'), bg) >= 3, `${sel} --border-strong`);
      assert.ok(contrast(value(css, '--accent'), bg) >= 3, `${sel} --accent`);
      assert.ok(contrast(value(css, '--accent-fg'), value(css, '--accent')) >= 4.5, `${sel} --accent-fg`);
    }
  }
});

test('Theme Studio derives roles from four picked colours and the controls map to tokens', () => {
  const custom = block(':root[data-custom]');
  for (const role of ['--elevated', '--border', '--border-strong', '--text-muted', '--text-subtle']) {
    assert.match(custom, new RegExp(`${role}: color-mix\\(`), role);
  }
  for (const sel of ['[data-font-ui="onest"]', '[data-font-ui="suse"]', '[data-font-display="kodchasan"]', ':root[data-ambient="off"]', ':root[data-ambient="vivid"]', ':root[data-radius="sharp"]', ':root[data-radius="soft"]',
    ':root[data-font-ui="system"]', ':root[data-font-ui="geometric"]', ':root[data-font-ui="technical"]',
    ':root[data-font-display="editorial"]', ':root[data-font-display="sans"]', ':root[data-font-mono="system"]']) {
    assert.ok(tokens.includes(`${sel} {`), `missing ${sel}`);
  }
  assert.match(tokens, /--ambient: color-mix\(in oklab, var\(--accent\) var\(--ambient-pct\)/);
  assert.match(tokens, /--font-ui: var\(--ui-font\)/);
  const settings = fs.readFileSync(path.join(V2, 'shell', 'AppearancePage.tsx'), 'utf8');
  assert.match(settings, /type="color"/);
  assert.match(settings, /settings\.ap\.backToTheme/);
  assert.match(settings, /settings\.contrast\.low/);
  const themeTs = fs.readFileSync(path.join(V2, 'shell', 'theme.ts'), 'utf8');
  assert.match(themeTs, /usePref<Appearance>\('appearance'/, 'appearance persists in localStorage');
  assert.match(themeTs, /root\.style\.setProperty\(k, v\)/, 'custom colours apply on :root');
  for (const k of ['bg', 'surface', 'text', 'accent']) assert.match(themeTs, new RegExp(`'--${k}': ${k === 'bg' ? 'oled \\? null : ' : k === 'surface' ? 'oled && !ownCards \\? null : ' : ''}custom\\.${k}`), `--${k} is one of the inline properties`);
});

// Settings → Layout (2026-11-28). layout-model.ts is plain TypeScript with no imports, so Node's
// type stripping loads it directly.
const layoutModel = () => require(path.join(V2, 'shell', 'layout-model.ts'));

test('rail sections reorder with Move Up / Move Down and drag, and hide individually', () => {
  const { DEFAULT_LAYOUT, moveRailSection, reorderRail, setRailVisible, visibleRailSections } = layoutModel();
  const ids = (rail) => rail.map((e) => e.id);
  const rail = DEFAULT_LAYOUT.rail;
  assert.deepEqual(ids(rail), ['projects', 'recents'], 'the Chat list has two movable sections (L38 PR 3: Quick actions and Surfaces went with the pages they listed)');
  assert.deepEqual(ids(moveRailSection(rail, 'recents', -1)), ['recents', 'projects']);
  assert.equal(moveRailSection(rail, 'projects', -1), rail, 'the top section cannot move up');
  assert.equal(moveRailSection(rail, 'recents', 1), rail, 'the bottom section cannot move down');
  assert.deepEqual(ids(reorderRail(rail, 1, 0)), ['recents', 'projects']);
  assert.deepEqual(ids(rail), ['projects', 'recents'], 'helpers do not mutate');
  const hidden = setRailVisible(rail, 'projects', false);
  assert.deepEqual(visibleRailSections(hidden), ['recents']);
});

test('a stored layout is normalized: bad values fall back, rail ids dedupe and missing ones return', () => {
  const { normalizeLayout, DEFAULT_LAYOUT } = layoutModel();
  assert.deepEqual(normalizeLayout(null), DEFAULT_LAYOUT);
  const l = normalizeLayout({
    rail: [{ id: 'recents', visible: false }, { id: 'recents', visible: true }, { id: 'bogus', visible: true }, { id: 'quick' }],
    modeSwitch: 'topbar', suggestions: 'nope', quickPills: 'hide', inspector: 'pinned', density: 'compact',
  });
  assert.deepEqual(l.rail, [
    { id: 'recents', visible: false }, { id: 'projects', visible: true },
  ]);
  assert.equal('modeSwitch' in l, false, 'the Chat | Agent switcher setting is gone; an old stored value is ignored');
  assert.equal(l.suggestions, 'show');
  assert.equal(l.quickPills, 'hide');
  assert.equal(l.inspector, 'pinned');
  assert.equal(l.density, 'compact');
});

test('Reset UI clears appearance, layout and rail/inspector prefs and nothing else', () => {
  const { clearUiPrefs, RESET_PREF_KEYS } = layoutModel();
  const store = new Map(['appearance', 'layout', 'theme', 'railCollapsed', 'inspectorOpen', 'lastModel', 'quickEngine']
    .map((k) => [`noevia.v2.${k}`, '1']));
  clearUiPrefs({ removeItem: (k) => store.delete(k) });
  assert.deepEqual([...store.keys()].sort(), ['noevia.v2.lastModel', 'noevia.v2.quickEngine']);
  assert.ok(RESET_PREF_KEYS.includes('appearance') && RESET_PREF_KEYS.includes('layout'));
  assert.doesNotThrow(() => clearUiPrefs({ removeItem: () => { throw new Error('private mode'); } }));
});

test('Reset UI to default sits in Appearance and Layout behind an AlertDialog confirmation', () => {
  const settings = fs.readFileSync(path.join(V2, 'shell', 'SettingsPage.tsx'), 'utf8');
  assert.match(fs.readFileSync(path.join(V2, 'lib', 'settings-search.ts'), 'utf8'), /'Appearance', 'Layout'/, 'the page list lives in lib/settings-search.ts (one list for the dialog, its search and the rail search)');
  assert.match(settings, /restoreInHead && !noMatch && <ResetUiButton onReset=\{onResetUi\} \/>/);
  assert.match(settings, /restore=\{<ResetUiButton onReset=\{onResetUi\} line \/>\}/, 'the last line of Appearance > Colors');
  const reset = settings.slice(settings.indexOf('function ResetUiButton'), settings.indexOf('function LayoutPane'));
  assert.match(reset, /<AlertDialogTrigger asChild>[\s\S]*RotateCcw[\s\S]*settings\.restoreDefaults/);
  assert.match(reset, /<AlertDialogCancel>\{t\('common\.cancel'\)\}<\/AlertDialogCancel>/);
  assert.match(reset, /<AlertDialogAction[^>]*onClick=\{onReset\}>\{t\('settings\.reset\.confirm'\)\}<\/AlertDialogAction>/);
  assert.match(reset, /settings\.reset\.body/);
  const shell = fs.readFileSync(path.join(V2, 'shell', 'AppShell.tsx'), 'utf8');
  const fn = shell.slice(shell.indexOf('const resetUi'), shell.indexOf('};', shell.indexOf('const resetUi')));
  for (const call of ['setTheme(DEFAULT_THEME)', 'setAppearance(DEFAULT_APPEARANCE)', 'setLayout(DEFAULT_LAYOUT)', 'setMenus({})', 'setRailCollapsed(false)', 'clearUiPrefs(safeLocal)']) {
    assert.ok(fn.includes(call), `resetUi calls ${call}`);
  }
});

test('layout modules are wired: rail order, switcher placement, suggestions, pills, inspector, density', () => {
  const read = (...p) => fs.readFileSync(path.join(V2, ...p), 'utf8');
  assert.match(read('shell', 'layout.ts'), /usePref<Layout>\('layout'/, 'layout persists as noevia.v2.layout');
  assert.match(read('shell', 'layout.ts'), /ds\.density = 'compact'/);
  assert.ok(tokens.includes(':root[data-density="compact"] {'));
  assert.match(read('shell', 'Rail.tsx'), /visibleRailSections\(rail\)/);
  const chat = read('surfaces', 'Chat.tsx');
  assert.doesNotMatch(chat, /ModeSegment|segmentInTopbar|layout\.modeSwitch/, 'one mode switch only (the top one): Chat has no second Chat | Agent segment');
  assert.match(chat, /layout\.suggestions === 'show' && <ul aria-label=\{t\('chat\.suggestions'\)\}/);
  assert.match(read('shell', 'SurfaceLayout.tsx'), /\{isMobile && !calm && <QuickToggles \/>\}/, 'the Engine pill is drawn (not on a code task, whose bar holds Stop alone), the one way into Engine: in the page bar on a phone');
  assert.match(read('shell', 'SlimMenu.tsx'), /data-engine-light/, 'on a computer its light is on Settings');
  assert.doesNotMatch(read('shell', 'SurfaceLayout.tsx'), /quickPills/);
  assert.match(read('shell', 'AppShell.tsx'), /layout\.inspector === 'pinned'\) setInspectorOpen\(true\)/);
});

// Agents hub + parity pass (2026-11-28).
test('the rail offers no Daily brief or Spaces entry, one desktop Settings control, and links to Diary only as the Diary surface', () => {
  const rail = fs.readFileSync(path.join(V2, 'shell', 'Rail.tsx'), 'utf8');
  assert.doesNotMatch(rail, /brief/i);
  assert.doesNotMatch(rail, /(go|goPath|nav)\('spaces'/, 'nothing in the rail opens Spaces');
  assert.match(rail, /<ProfileButton onSettings=\{onSettings\} \/>/, 'one account button; Settings is in the slim menu');
  assert.doesNotMatch(rail, /TOP_ACTIONS|rail\.scheduled/, 'no Scheduled row: it opened a page with no schedule list (L38-020)');
  // Diary's own list (Journal, Files) is the one place the rail links into Diary, and only while you are in Diary.
  assert.doesNotMatch(rail.replace(/function DiaryList[\s\S]*?\n}\n/, '').replace(/diary: \{ label: 'Diary'[^}]*\}/, ''), /nav\('diary'|go\('diary'|to: 'diary'/);
  const diary = fs.readFileSync(path.join(V2, 'surfaces', 'Diary.tsx'), 'utf8');
  assert.doesNotMatch(diary, /brief/i, 'Diary stays a personal journal');
  const routes = fs.readFileSync(path.join(V2, 'shell', 'routes.ts'), 'utf8');
  assert.match(routes, /export function go\(surface: Surface, sub\?: string\)/);
  assert.match(routes, /export function useSubroute\(\)/);
});

test('legacy parity: chat search, pin, rename, move, export, archive and delete; the Tools sheet in the composer', () => {
  const rail = fs.readFileSync(path.join(V2, 'shell', 'Rail.tsx'), 'utf8');
  for (const label of ["t('rail.unpin') : t('rail.pin')", 'rail.rename', 'rail.exportMarkdown', 'rail.moveToProject', "t('rail.unarchive') : t('rail.archive')", "t('common.delete')", 'rail.archivedChats', 'rail.searchChats']) {
    assert.ok(rail.includes(label), label);
  }
  assert.match(rail, /<AlertDialogAction[\s\S]*?\}\}>\{t\('common\.delete'\)\}<\/AlertDialogAction>/, 'delete asks first');
  const composer = fs.readFileSync(path.join(V2, 'components', 'Composer.tsx'), 'utf8');
  // L38 PR 7b: one Tools button (no Web chip, no + menu); attach is the paperclip, and the Tools sheet links to the connections.
  assert.doesNotMatch(composer, /useWebChip|usePref\('webSearch'|Connectors \(MCP\)|Add files|From the vault|Project context|DropdownMenu/);
  assert.match(composer, /<ToolsSheet chat=\{toolsChat\} \/>/);
  assert.match(composer, /data-control="attach"/);
  assert.match(fs.readFileSync(path.join(V2, 'components', 'ToolsSheet.tsx'), 'utf8'), /openSettings\('Integrations'\)[\s\S]*chat\.tools\.manage/);
  const chat = fs.readFileSync(path.join(V2, 'surfaces', 'Chat.tsx'), 'utf8');
  // Phase 2: Pin and Export live once, in the chat's rail menu; the chat header keeps only Copy chat.
  assert.ok(chat.includes('Copy chat'));
  for (const dup of ['Export chat as Markdown', "'Unpin chat' : 'Pin chat'"]) assert.ok(!chat.includes(dup), dup);
});

test('Phase 2: v2 runs on the live API (session, chat lists, transcript, stream) behind the same sign-in', () => {
  const main = fs.readFileSync(path.join(V2, 'main.tsx'), 'utf8');
  assert.match(main, /<SessionGate[\s\S]*<SignedInApp \/>/);
  assert.match(fs.readFileSync(path.join(V2, 'shell', 'SignedIn.tsx'), 'utf8'), /<WorkspaceProvider>[\s\S]*<AppShell \/>/);
  const session = fs.readFileSync(path.join(V2, 'data', 'session.tsx'), 'utf8');
  for (const call of ['probeSession', 'passwordLogin', 'logout', "'noevia:unauthorized'"]) assert.ok(session.includes(call), call);
  const ws = fs.readFileSync(path.join(V2, 'data', 'workspace.tsx'), 'utf8');
  for (const call of ['fetchWorkspace', 'saveFreeChats', 'saveProjectChats', 'moveChatToProject', 'deleteFreeChat', 'enqueueKeyed']) assert.ok(ws.includes(call), call);
  const chat = fs.readFileSync(path.join(V2, 'data', 'use-chat.ts'), 'utf8') + '\n' + fs.readFileSync(path.join(V2, 'data', 'chat-streams.ts'), 'utf8');
  for (const call of ['streamChat(', 'saveChatHistory(', 'fetchChatHistoryRevision(', 'planRegenerate(', 'editBase(', 'rerunBase(', 'selectAnswer(', 'selectBranch(', 'entry.controller?.abort()', "chat.interrupted.continuePrompt"]) assert.ok(chat.includes(call), call);
  const view = fs.readFileSync(path.join(V2, 'surfaces', 'Chat.tsx'), 'utf8');
  for (const label of ['chat.editRerun', 'chat.saveRerun', 'chat.regenerate', 'kind="answer"', 'kind="version"', 'chat.jumpToLatest', "t('chat.interrupted.continue')", 'chat.approval.allowChat']) assert.ok(view.includes(label), label);
  for (const mock of ['RECENT_CHATS', 'PINNED_PROJECTS', 'MODELS']) {
    assert.doesNotMatch(fs.readFileSync(path.join(V2, 'shell', 'Rail.tsx'), 'utf8'), new RegExp(`\\b${mock}\\b`), `Rail uses no ${mock}`);
    assert.doesNotMatch(view, new RegExp(`\\b${mock}\\b`), `Chat uses no ${mock}`);
  }
  const settings = fs.readFileSync(path.join(V2, 'shell', 'SettingsPage.tsx'), 'utf8');
  assert.match(fs.readFileSync(path.join(V2, 'lib', 'settings-search.ts'), 'utf8'), /'Account', 'Devices', 'Assistant', 'Memory', 'Integrations', 'Privacy', 'Constitution', 'Your data', 'Providers', 'Engine'/);
  const accountsAi = fs.readFileSync(path.join(V2, 'shell', 'AccountsAiPane.tsx'), 'utf8');
  assert.match(settings, /<PrivacyPane[\s\S]*<DataPane archive=\{isMobile\} \/>[\s\S]*<AccountPane \/>/);
  assert.match(accountsAi, /<EnginePane \/>[\s\S]*<StorageSection[^>]*\/>[\s\S]*<ConnectorsSection \/>[\s\S]*<AccountPane \/>/);
});

test('Phase 2: the rail lists Projects once (the surface row hides while the Projects section shows)', () => {
  const rail = fs.readFileSync(path.join(V2, 'shell', 'Rail.tsx'), 'utf8');
  assert.doesNotMatch(rail, /RAIL_ORDER|hideProjects/, 'no surface rows: Projects is the one section that lists them (L38 PR 3)');
  assert.equal((rail.match(/<ProjectsList\b/g) || []).length, 1, 'ProjectsList is drawn in one place');
});

test('npm run build is the v2 build only: it empties dist/ and also writes the same page as index.html', () => {
  const build = fs.readFileSync(path.join(ROOT, 'scripts', 'build.cjs'), 'utf8');
  assert.match(build, /'--config', path\.join\(__dirname, '\.\.', 'vite\.v2\.config\.ts'\)/);
  assert.doesNotMatch(build, /emptyOutDir|NOEVIA_SKIP_V2/);
  assert.match(build, /copyFileSync\(page, path\.join\(outDir, 'index\.html'\)\)/);
  const cfg = fs.readFileSync(path.join(ROOT, 'vite.v2.config.ts'), 'utf8');
  assert.match(cfg, /publicDir: resolve\(import\.meta\.dirname, 'public'\)/, 'public/ is copied beside the page (A4)');
  assert.match(cfg, /assetsDir: 'v2-assets'/);
  assert.match(cfg, /outDir: 'dist'/);
  assert.match(cfg, /emptyOutDir: true/);
  assert.match(cfg, /__NOEVIA_BUILD__/);
});

// Round 2 (2026-11-28): Agent Workspace Mode, away summary, AG-UI cards, parity fixes.
test('parity: Stop generating, global shortcuts, one Search chats button in the rail', () => {
  const composer = fs.readFileSync(path.join(V2, 'components', 'Composer.tsx'), 'utf8');
  assert.match(composer, /aria-label=\{t\('chat\.composer\.stop'\)\} onClick=\{onStop\}/);
  assert.match(fs.readFileSync(path.join(V2, 'surfaces', 'Chat.tsx'), 'utf8'), /streaming=\{chat\.streaming\} onStop=\{chat\.stop\}/);
  const shell = fs.readFileSync(path.join(V2, 'shell', 'AppShell.tsx'), 'utf8');
  assert.match(shell, /k === ','[\s\S]*openSettingsPage\(\)[\s\S]*k === 'o' && e\.shiftKey/);
  assert.match(fs.readFileSync(path.join(V2, 'shell', 'CommandPalette.tsx'), 'utf8'), /e\.key\.toLowerCase\(\) !== 'k'/, '⌘K is the palette\'s own, in every mode');
  const rail = fs.readFileSync(path.join(V2, 'shell', 'Rail.tsx'), 'utf8');
  assert.equal(rail.match(/aria-label=\{t\('rail\.searchChats'\)\}/g).length, 1);
});

test('QA batch: replies render Markdown, the Thinking panel folds, sample-data pages say so, and real data feeds the badge, Engine, Projects and the Tools sheet', () => {
  const read = (...p) => fs.readFileSync(path.join(V2, ...p), 'utf8');
  const chat = read('surfaces', 'Chat.tsx');
  assert.match(chat, /<ReplyProse text=\{m\.content\}/);
  assert.match(fs.readFileSync(path.join(__dirname, '../../src/v2/components/ReplyProse.tsx'), 'utf8'), /function ReplyProse[\s\S]{0,400}MarkdownPreview text=\{text\} autolink/);
  assert.match(chat, /function ThinkingPanel[\s\S]*useEffect\(\(\) => \{ if \(!touched\.current\) setOpen\(noAnswer\)/);
  // Pages that still show sample data carry the Preview note; the rail badge counts real code tasks only.
  for (const f of ['Agents.tsx', 'Projects.tsx']) assert.doesNotMatch(read('surfaces', f), /data\/mock|preview=/, `${f} shows no sample data`);
  // The Models page shows no sample data at all (2026-12-08), so it has no preview note either.
  for (const f of ['Engine.tsx', 'EngineGet.tsx', 'AiModels.tsx']) assert.doesNotMatch(read('surfaces', f), /PreviewNote|data\/mock/, `${f} shows no sample data`);
  const rail = read('shell', 'Rail.tsx');
  assert.doesNotMatch(rail, /NEEDS_YOU_COUNT/);
  assert.match(rail, /useWaiting\(\)/);
  assert.match(read('data', 'active-tasks.tsx'), /\/api\/code\/active/);
  // Engine and Projects read the server, and Projects creates and deletes for real.
  assert.match(read('surfaces', 'Engine.tsx'), /fetchInstalledModels/);
  assert.match(read('data', 'engine-status.ts'), /fetchStats/);
  const projects = read('surfaces', 'Projects.tsx');
  assert.match(projects, /createProject\(/);
  assert.match(projects, /deleteProject\(/);
  assert.doesNotMatch(projects, /PROJECTS\b/);
  // The turn says whether web search was pinned (webMode) and carries no tool list: the server decides what to offer.
  assert.match(read('data', 'chat-streams.ts'), /\.\.\.webModeRequest\(chatId\),/);
  assert.doesNotMatch(read('data', 'chat-streams.ts'), /turnToolboxes|turnBoxesFor|fetchPermittedTools/);
  // "Add files" is real inside a project (it uploads into the project); the disabled entries remain only for the unfinished switch.
  assert.match(read('components', 'Composer.tsx'), /chat\.composer\.addToProject/);
  assert.doesNotMatch(read('components', 'Composer.tsx'), /Attach files in the classic chat for now/);
  assert.match(chat, /chat\.noAnswer/);
  assert.match(read('surfaces', 'Agents.tsx'), /function LiveTools[\s\S]*fetchPermittedTools\(null, 'chat'\)/);
  assert.match(read('surfaces', 'Agents.tsx'), /decideTask\(task\.projectId, task\.id, approvalId, decision\)/);
  assert.match(read('surfaces', 'Agents.tsx'), /<TaskApproval key=\{approval\.id\} approval=\{approval\} empty=\{empty\} busy=\{busy\} onDecide=\{\(d, id\) => void decide\(d, id\)\}/);
  // There are no sample cards to answer any more, and a project page starts a chat inside its project.
  assert.doesNotMatch(read('surfaces', 'Agents.tsx'), /agents\.sample\.cardNoAgent|setSampleDecided/);
  assert.match(read('surfaces', 'Projects.tsx'), /queueProjectChat\(\{ chatId: id, projectId: project\.id, text \}\)/);
  // The open chat's own project wins; a chat that has no row yet is filed where it was started (looked up for the chat open now).
  assert.match(read('surfaces', 'Chat.tsx'), /const started = peekProjectChat\(chatId\);/);
  // #223: the chat's home is worked out once and handed to useChat (and to the model choice, which only a free chat holds).
  assert.match(read('surfaces', 'Chat.tsx'), /const chatHome = row \? row\.projectId \?\? null : started\?\.projectId \?\? freshHere\?\.projectId \?\? null;/);
  assert.match(read('surfaces', 'Chat.tsx'), /useChat\(chatId, row, !!sub && !started, chatHome, /);
});
