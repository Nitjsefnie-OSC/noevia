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

test('exactly three elevation steps and no blur or glass', () => {
  const shadows = new Set([...tokens.matchAll(/--shadow-([a-z]+):/g)].map((m) => m[1]));
  assert.deepEqual([...shadows].sort(), ['overlay', 'raised']); // plus the implicit none
  assert.doesNotMatch(tokens, /blur\(|backdrop-filter/);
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
  assert.match(routes, /\['chat', 'agents', 'projects', 'diary', 'engine', 'spaces', 'assistants', 'ai', 'make', 'settings'\]/);
  const shell = fs.readFileSync(path.join(V2, 'shell', 'AppShell.tsx'), 'utf8');
  // Mobile bottom bar (owner, 2026-11-30): Chat, Agents, Diary and More; Projects sits under More with the other surfaces.
  assert.match(shell, /const TABS: Surface\[\] = \['chat', 'agents', 'diary'\]/);
  assert.match(shell, /const MORE_SURFACES: Surface\[\] = \['projects', 'engine', 'spaces', 'assistants'\]/);
  assert.match(shell, /More/);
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
  for (const sel of [':root[data-ambient="off"]', ':root[data-ambient="vivid"]', ':root[data-radius="sharp"]', ':root[data-radius="soft"]',
    ':root[data-font-ui="system"]', ':root[data-font-ui="geometric"]', ':root[data-font-ui="technical"]',
    ':root[data-font-display="editorial"]', ':root[data-font-display="sans"]', ':root[data-font-mono="system"]']) {
    assert.ok(tokens.includes(`${sel} {`), `missing ${sel}`);
  }
  assert.match(tokens, /--ambient: color-mix\(in oklab, var\(--accent\) var\(--ambient-pct\)/);
  assert.match(tokens, /--font-ui: var\(--ui-font\)/);
  const settings = fs.readFileSync(path.join(V2, 'shell', 'SettingsPage.tsx'), 'utf8');
  assert.match(settings, /type="color"/);
  assert.match(settings, /settings\.studio\.reset/);
  assert.match(settings, /settings\.contrast\.low/);
  const themeTs = fs.readFileSync(path.join(V2, 'shell', 'theme.ts'), 'utf8');
  assert.match(themeTs, /usePref<Appearance>\('appearance'/, 'appearance persists in localStorage');
  assert.match(themeTs, /root\.style\.setProperty\(k, v\)/, 'custom colours apply on :root');
  for (const k of ['bg', 'surface', 'text', 'accent']) assert.match(themeTs, new RegExp(`'--${k}': ${k === 'bg' || k === 'surface' ? 'oled \\? null : ' : ''}custom\\.${k}`), `--${k} is one of the inline properties`);
});

// Settings → Layout (2026-11-28). layout-model.ts is plain TypeScript with no imports, so Node's
// type stripping loads it directly.
const layoutModel = () => require(path.join(V2, 'shell', 'layout-model.ts'));

test('rail sections reorder with Move Up / Move Down and drag, and hide individually', () => {
  const { DEFAULT_LAYOUT, moveRailSection, reorderRail, setRailVisible, visibleRailSections } = layoutModel();
  const ids = (rail) => rail.map((e) => e.id);
  const rail = DEFAULT_LAYOUT.rail;
  assert.deepEqual(ids(rail), ['quick', 'surfaces', 'projects', 'recents']);
  assert.deepEqual(ids(moveRailSection(rail, 'recents', -1)), ['quick', 'surfaces', 'recents', 'projects']);
  assert.deepEqual(ids(moveRailSection(rail, 'quick', 1)), ['surfaces', 'quick', 'projects', 'recents']);
  assert.equal(moveRailSection(rail, 'quick', -1), rail, 'the top section cannot move up');
  assert.equal(moveRailSection(rail, 'recents', 1), rail, 'the bottom section cannot move down');
  assert.deepEqual(ids(reorderRail(rail, 3, 0)), ['recents', 'quick', 'surfaces', 'projects']);
  assert.deepEqual(ids(rail), ['quick', 'surfaces', 'projects', 'recents'], 'helpers do not mutate');
  const hidden = setRailVisible(rail, 'projects', false);
  assert.deepEqual(visibleRailSections(hidden), ['quick', 'surfaces', 'recents']);
  assert.deepEqual(visibleRailSections(reorderRail(hidden, 3, 0), true), ['quick', 'surfaces'], 'collapsed rail draws icon sections only');
});

test('a stored layout is normalized: bad values fall back, rail ids dedupe and missing ones return', () => {
  const { normalizeLayout, DEFAULT_LAYOUT } = layoutModel();
  assert.deepEqual(normalizeLayout(null), DEFAULT_LAYOUT);
  const l = normalizeLayout({
    rail: [{ id: 'recents', visible: false }, { id: 'recents', visible: true }, { id: 'bogus', visible: true }, { id: 'quick' }],
    modeSwitch: 'topbar', suggestions: 'nope', quickPills: 'hide', inspector: 'pinned', density: 'compact',
  });
  assert.deepEqual(l.rail, [
    { id: 'recents', visible: false }, { id: 'quick', visible: true }, { id: 'surfaces', visible: true }, { id: 'projects', visible: true },
  ]);
  assert.equal(l.modeSwitch, 'topbar');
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
  assert.match(settings, /cat === 'Appearance' \|\| cat === 'Layout'[\s\S]*<ResetUiButton onReset=\{onResetUi\} \/>/);
  const reset = settings.slice(settings.indexOf('function ResetUiButton'), settings.indexOf('function LayoutPane'));
  assert.match(reset, /<AlertDialogTrigger asChild>[\s\S]*RotateCcw[\s\S]*settings\.restoreDefaults/);
  assert.match(reset, /<AlertDialogCancel>\{t\('common\.cancel'\)\}<\/AlertDialogCancel>/);
  assert.match(reset, /<AlertDialogAction[^>]*onClick=\{onReset\}>\{t\('settings\.reset\.confirm'\)\}<\/AlertDialogAction>/);
  assert.match(reset, /settings\.reset\.body/);
  const shell = fs.readFileSync(path.join(V2, 'shell', 'AppShell.tsx'), 'utf8');
  const fn = shell.slice(shell.indexOf('const resetUi'), shell.indexOf('};', shell.indexOf('const resetUi')));
  for (const call of ['setTheme(DEFAULT_THEME)', 'setAppearance(DEFAULT_APPEARANCE)', 'setLayout(DEFAULT_LAYOUT)', 'setRailCollapsed(false)', 'clearUiPrefs(safeLocal)']) {
    assert.ok(fn.includes(call), `resetUi calls ${call}`);
  }
});

test('layout modules are wired: rail order, switcher placement, suggestions, pills, inspector, density', () => {
  const read = (...p) => fs.readFileSync(path.join(V2, ...p), 'utf8');
  assert.match(read('shell', 'layout.ts'), /usePref<Layout>\('layout'/, 'layout persists as noevia.v2.layout');
  assert.match(read('shell', 'layout.ts'), /ds\.density = 'compact'/);
  assert.ok(tokens.includes(':root[data-density="compact"] {'));
  assert.match(read('shell', 'Rail.tsx'), /visibleRailSections\(rail, collapsed\)/);
  const chat = read('surfaces', 'Chat.tsx');
  assert.match(chat, /center=\{segmentInTopbar \? <ModeSegment \/> : undefined\}/);
  assert.match(chat, /layout\.modeSwitch !== 'hidden' && !segmentInTopbar && <ModeSegment \/>/);
  assert.match(chat, /layout\.suggestions === 'show' && <ul aria-label=\{t\('chat\.suggestions'\)\}/);
  assert.match(read('shell', 'SurfaceLayout.tsx'), /layout\.quickPills === 'show' && <QuickToggles \/>/);
  assert.match(read('shell', 'AppShell.tsx'), /layout\.inspector === 'pinned'\) setInspectorOpen\(true\)/);
});

// Agents hub + parity pass (2026-11-28).
test('the rail offers no Daily brief or Spaces entry, one desktop Settings control, and links to Diary only as the Diary surface', () => {
  const rail = fs.readFileSync(path.join(V2, 'shell', 'Rail.tsx'), 'utf8');
  const actions = rail.slice(rail.indexOf('const TOP_ACTIONS'), rail.indexOf('];', rail.indexOf('const TOP_ACTIONS')));
  assert.doesNotMatch(actions, /brief/i);
  assert.match(rail, /const ORDER: Surface\[\] = \['chat', 'agents', 'projects', 'diary', 'assistants', 'engine'\];/);
  assert.doesNotMatch(rail, /(go|goPath|nav)\('spaces'/, 'nothing in the rail opens Spaces');
  assert.match(rail, /<AccountRow collapsed=\{collapsed\} onSettings=\{onSettings\} \/>/, 'the desktop rail passes no gear');
  assert.match(actions, /id: 'scheduled', label: 'rail\.scheduled', icon: Clock, to: 'agents', sub: 'tasks'/);
  assert.doesNotMatch(actions, /'diary'/);
  assert.doesNotMatch(rail.replace(/diary: \{ label: 'Diary'[^}]*\}/, ''), /nav\('diary'|go\('diary'|to: 'diary'/);
  const diary = fs.readFileSync(path.join(V2, 'surfaces', 'Diary.tsx'), 'utf8');
  assert.doesNotMatch(diary, /brief/i, 'Diary stays a personal journal');
  const routes = fs.readFileSync(path.join(V2, 'shell', 'routes.ts'), 'utf8');
  assert.match(routes, /export function go\(surface: Surface, sub\?: string\)/);
  assert.match(routes, /export function useSubroute\(\)/);
});

test('Agents is a hub with Feed (default), Tasks, Outputs and Access sub-tabs', () => {
  const agents = fs.readFileSync(path.join(V2, 'surfaces', 'Agents.tsx'), 'utf8');
  assert.match(agents, /export const AGENT_TABS = \['feed', 'tasks', 'outputs', 'access'\] as const/);
  assert.match(agents, /: tabs\[0\];/, 'the first tab is the default: Feed with the switch on or the backend answering');
  assert.match(agents, /unfinished \? AGENT_TABS/, 'Feed leads AGENT_TABS');
  for (const tab of ['feed', 'tasks', 'outputs', 'access']) assert.match(agents, new RegExp(`<TabsContent value="${tab}"`));
  // The sample parts below show with "Show unfinished features" on (tests/client/v2-unfinished.test.cjs checks the off view).
  // Feed: channel pills, proactive cards, AG-UI approvals, inline harness chooser kept.
  assert.match(agents, /agents\.ch\.everything/);
  assert.match(agents, /t\('agents\.ch\.new'\)/);
  assert.match(agents, /t\('agents\.openBrowser'\)/);
  assert.match(agents, />\{t\('agents\.approve'\)\}<\/button>[\s\S]*>\{t\('agents\.deny'\)\}<\/button>/);
  assert.match(agents, /<HarnessChooser/);
  // Tasks: filters, statuses with the amber half-dot, quick add.
  for (const f of ['fToday', 'fAll', 'fResolved', 'fArchived']) assert.match(agents, new RegExp(`key: 'agents\\.tasks\\.${f}'`));
  assert.match(agents, /running: 'agents\.state\.running', 'needs-input': 'agents\.state\.needsInput', queued: 'agents\.state\.queued', done: 'agents\.state\.done',\s+failed: 'agents\.state\.failed', cancelled: 'agents\.state\.cancelled'/);
  assert.match(agents, /border-warning">\s*<span className="absolute inset-y-0 left-0 w-1\/2 bg-warning"/);
  assert.match(agents, /placeholder=\{t\('agents\.tasks\.addPlaceholder'\)\}/);
  // Outputs open in the inspector; Access lists the vault as never in model context.
  assert.match(agents, /openInspector\('output'\)/);
  assert.match(agents, /t\('agents\.access\.vault'\)/);
  assert.match(agents, /t\('agents\.access\.suggested'\)/);
  assert.match(agents, /<TabsTrigger value="desktop">\{t\('agents\.insp\.browser'\)\}<\/TabsTrigger>/);
  assert.match(agents, /t\('agents\.desktop\.youControl'\)/);
  assert.match(agents, /t\('agents\.desktop\.snapshot'\)/);
  const mock = fs.readFileSync(path.join(V2, 'data', 'mock.ts'), 'utf8');
  assert.match(mock, /CHANNELS = \['server-management', 'school', 'small-business'\]/);
  for (const g of ['Files & docs', 'Mail', 'Calendar', 'Server \/ SSH', 'Encrypted credentials vault', 'Remote browser container']) {
    assert.match(mock, new RegExp(`title: '${g}'`), g);
  }
  assert.match(mock, /Morning briefing/);
});

test('legacy parity: chat search, pin, rename, move, export, archive and delete; web search and connectors in the composer', () => {
  const rail = fs.readFileSync(path.join(V2, 'shell', 'Rail.tsx'), 'utf8');
  for (const label of ["t('rail.unpin') : t('rail.pin')", 'rail.rename', 'rail.exportMarkdown', 'rail.moveToProject', "t('rail.unarchive') : t('rail.archive')", "t('common.delete')", 'rail.archivedChats', 'rail.searchChats']) {
    assert.ok(rail.includes(label), label);
  }
  assert.match(rail, /<AlertDialogAction[\s\S]*?\}\}>\{t\('common\.delete'\)\}<\/AlertDialogAction>/, 'delete asks first');
  const composer = fs.readFileSync(path.join(V2, 'components', 'Composer.tsx'), 'utf8');
  assert.match(composer, /useWebChip\(chatId, home\)/);
  assert.doesNotMatch(composer, /usePref\('webSearch'/);
  assert.match(composer, /Connectors \(MCP\)/);
  assert.match(composer, /Add files/);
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
  assert.match(fs.readFileSync(path.join(V2, 'lib', 'settings-search.ts'), 'utf8'), /'Account', 'Devices', 'Assistant', 'Memory', 'Integrations', 'Privacy', 'Your data', 'Providers', 'Engine'/);
  assert.match(settings, /<AccountPane \/>[\s\S]*<IntegrationsPane \/>[\s\S]*<PrivacyPane[\s\S]*<DataPane \/>[\s\S]*<EnginePane \/>/);
});

test('Phase 2: the rail lists Projects once (the surface row hides while the Projects section shows)', () => {
  const rail = fs.readFileSync(path.join(V2, 'shell', 'Rail.tsx'), 'utf8');
  assert.match(rail, /RAIL_ORDER\.filter\(\(s\) => !\(hideProjects && s === 'projects'\) && !\(hideChat && s === 'chat'\) && !\(omitSurfaces && omitSurfaces\.includes\(s\)\) && surfaceVisible\(s, facts\)\)/);
  assert.match(rail, /hideProjects=\{projectsShown\}/);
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
test('Agent Workspace Mode: three presets, normalized, default Briefing Hub, picked in Settings → Layout', () => {
  const { AGENT_MODES, DEFAULT_LAYOUT, normalizeLayout } = layoutModel();
  assert.deepEqual(AGENT_MODES.map((m) => m.id), ['briefing', 'stream', 'console']);
  assert.deepEqual(AGENT_MODES.map((m) => m.label), ['Briefing Hub', 'Minimal Stream', 'Operator Console']);
  assert.equal(DEFAULT_LAYOUT.agentMode, 'briefing');
  assert.equal(normalizeLayout({ agentMode: 'console' }).agentMode, 'console');
  assert.equal(normalizeLayout({ agentMode: 'bogus' }).agentMode, 'briefing');
  const settings = fs.readFileSync(path.join(V2, 'shell', 'SettingsPage.tsx'), 'utf8');
  assert.match(settings, /<Section title="Agent workspace mode"[\s\S]*<AgentModePicker value=\{layout\.agentMode\}/);
  assert.match(settings, /role="radiogroup" aria-label="Agent workspace mode"/);
  const agents = fs.readFileSync(path.join(V2, 'surfaces', 'Agents.tsx'), 'utf8');
  assert.match(agents, /if \(mode === 'stream'\)[\s\S]*<StreamView/);
  assert.match(agents, /if \(mode === 'console'\)[\s\S]*<ConsoleView/);
  assert.match(agents, /setLayout\(\{ \.\.\.layout, agentMode: m\.id \}\)/, 'header switcher writes the same setting');
  assert.match(agents, /<BackgroundDots/);
  for (const pane of ['agents.console.sessions', 'agents.console.workspace', 'agents.console.toolCallsHead']) assert.ok(agents.includes(`t('${pane}')`), pane);
  assert.match(agents, /mode === 'stream' \? t\('agents\.pages\.backStream'\) : t\('agents\.pages\.backConsole'\)/, 'Tasks/Outputs/Access stay reachable in every mode');
});

test('Briefing Hub opens with what matters: away summary, approvals first, diff and gate cards', () => {
  const agents = fs.readFileSync(path.join(V2, 'surfaces', 'Agents.tsx'), 'utf8');
  assert.match(agents, /agents\.away\.title/);
  assert.match(agents, /aria-label=\{t\('agents\.feed\.needsAria'\)\} role="feed"[\s\S]*aria-label=\{t\('agents\.feed\.updatesAria'\)\} role="feed"/);
  assert.match(agents, /\{item\.diff && <DiffBlock diff=\{item\.diff\} \/>\}/);
  assert.match(agents, /\{item\.browser && onBrowser && <(?:Button|button)[^>]*>.*t\('agents\.openBrowser'\)/, 'remote browser only where it is needed (and only with the switch on)');
  assert.match(agents, /t\('agents\.flow\.open'\)/);
  const mock = fs.readFileSync(path.join(V2, 'data', 'mock.ts'), 'utf8');
  assert.match(mock, /state: 'gate'/);
  assert.match(mock, /diff: VAULT_DIFF/);
});

test('parity: Stop generating, global shortcuts, one Search chats button in the rail', () => {
  const composer = fs.readFileSync(path.join(V2, 'components', 'Composer.tsx'), 'utf8');
  assert.match(composer, /aria-label=\{t\('chat\.composer\.stop'\)\} onClick=\{onStop\}/);
  assert.match(fs.readFileSync(path.join(V2, 'surfaces', 'Chat.tsx'), 'utf8'), /streaming=\{chat\.streaming\} onStop=\{chat\.stop\}/);
  const shell = fs.readFileSync(path.join(V2, 'shell', 'AppShell.tsx'), 'utf8');
  assert.match(shell, /k === 'k'[\s\S]*RAIL_SEARCH_EVENT[\s\S]*k === ','[\s\S]*openSettingsPage\(\)[\s\S]*k === 'o' && e\.shiftKey/);
  const rail = fs.readFileSync(path.join(V2, 'shell', 'Rail.tsx'), 'utf8');
  assert.equal(rail.match(/aria-label=\{t\('rail\.searchChats'\)\}/g).length, 1);
});

test('QA batch: replies render Markdown, the Thinking panel folds, sample-data pages say so, and real data feeds the badge, Engine, Projects and the Web chip', () => {
  const read = (...p) => fs.readFileSync(path.join(V2, ...p), 'utf8');
  const chat = read('surfaces', 'Chat.tsx');
  assert.match(chat, /MarkdownPreview text=\{m\.content\} autolink/);
  assert.match(chat, /function ThinkingPanel[\s\S]*useEffect\(\(\) => \{ if \(!touched\.current\) setOpen\(noAnswer\)/);
  // Pages that still show sample data carry the Preview note; the rail badge counts real code tasks only.
  for (const f of ['Agents.tsx', 'Projects.tsx']) assert.match(read('surfaces', f), /preview=/, `${f} must say it is a preview`);
  // The Models page shows no sample data at all (2026-12-08), so it has no preview note either.
  for (const f of ['Engine.tsx', 'EngineGet.tsx', 'AiModels.tsx']) assert.doesNotMatch(read('surfaces', f), /PreviewNote|data\/mock/, `${f} shows no sample data`);
  const rail = read('shell', 'Rail.tsx');
  assert.doesNotMatch(rail, /NEEDS_YOU_COUNT/);
  assert.match(rail, /useActiveTasks\(\)/);
  assert.match(read('data', 'active-tasks.tsx'), /\/api\/code\/active/);
  // Engine and Projects read the server, and Projects creates and deletes for real.
  assert.match(read('surfaces', 'Engine.tsx'), /fetchInstalledModels/);
  assert.match(read('data', 'engine-status.ts'), /fetchStats/);
  const projects = read('surfaces', 'Projects.tsx');
  assert.match(projects, /createProject\(/);
  assert.match(projects, /deleteProject\(/);
  assert.doesNotMatch(projects, /PROJECTS\b/);
  // The Web chip adds the web-search toolbox to the turn; the + menu has no inert items.
  assert.match(read('data', 'chat-streams.ts'), /chosenWebChip\(chatId\) \?\? webSaved\(boxes\)[\s\S]*turnBoxesFor\(text, boxes, \[WEB_BOX\]\)[\s\S]*webChip,/);
  // "Add files" is real inside a project (it uploads into the project); the disabled entries remain only for the unfinished switch.
  assert.match(read('components', 'Composer.tsx'), /chat\.composer\.addToProject/);
  assert.doesNotMatch(read('components', 'Composer.tsx'), /Attach files in the classic chat for now/);
  assert.match(chat, /chat\.noAnswer/);
  assert.match(read('surfaces', 'Agents.tsx'), /function LiveTools[\s\S]*fetchPermittedTools\(null, 'chat'\)/);
  assert.match(read('surfaces', 'Agents.tsx'), /decideTask\(task\.projectId, task\.id, approval\.id, decision\)/);
  // Sample cards cannot be answered, and a project page starts a chat inside its project.
  assert.match(read('surfaces', 'Agents.tsx'), /<button type="button" className="btn sm ink" disabled title=\{t\('agents\.sample\.cardNoAgent'\)\}>\{t\('agents\.approve'\)\}<\/button>/);
  assert.match(read('surfaces', 'Agents.tsx'), /<button type="button" className="btn sm ghost" disabled title=\{t\('agents\.sample\.cardNoAgent'\)\}>\{t\('agents\.deny'\)\}<\/button>/);
  assert.doesNotMatch(read('surfaces', 'Agents.tsx'), /setSampleDecided/, 'a sample card has no answered state (#328: the dead Approved/Denied/Undo branch is gone)');
  assert.match(read('surfaces', 'Projects.tsx'), /queueProjectChat\(\{ chatId: id, projectId: project\.id, text \}\)/);
  // The open chat's own project wins; a chat that has no row yet is filed where it was started (looked up for the chat open now).
  assert.match(read('surfaces', 'Chat.tsx'), /const started = peekProjectChat\(chatId\);/);
  // #223: the chat's home is worked out once and handed to useChat (and to the model choice, which only a free chat holds).
  assert.match(read('surfaces', 'Chat.tsx'), /const chatHome = row \? row\.projectId \?\? null : started\?\.projectId \?\? freshHere\?\.projectId \?\? null;/);
  assert.match(read('surfaces', 'Chat.tsx'), /useChat\(chatId, row, !!sub && !started, chatHome, /);
});
