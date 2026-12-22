#!/usr/bin/env node
'use strict';
// Enforces the OPUS-DESIGN-SPEC §6 rules marked ⚙ for the v2 shell (src/v2). Dev-only.
//   tokens-only     no hex / rgb() / hsl() colour literal outside src/v2/tokens.css
//   arbitrary-value no Tailwind arbitrary value (`w-[13px]`, `bg-[#fff]`); arbitrary *variants*
//                   such as `data-[state=open]:` and `[&_svg]:` are fine
//   z-index         no z-index / z-<n> utility outside tokens.css (use z-sticky / z-overlay in ui/)
//   important       no !important outside tokens.css
//   overlay         no position:fixed / `fixed` utility and no createPortal outside components/ui/
//   glass           no blur / backdrop-filter / WebGL anywhere but the one .nv-glass recipe in tokens.css (owner, 2026-12-21)
//   inline-style    no style={{ … }} with colour, z-index or position outside components/ui/
//   transition-all  no transition: all / `transition-all`
//   100vh           no 100vh / h-screen (use 100dvh via h-dvh-shell)
//   container-min-w @container flex/grid containers must include min-w-0 so nowrap children cannot widen CSS grid tracks (#3993)
// Usage: node scripts/lint-v2.cjs [root]   (exits 1 with one line per finding)
const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(process.argv[2] || path.join(__dirname, '..', 'src', 'v2'));
const TOKENS = path.join(root, 'tokens.css');
const UI = path.join(root, 'components', 'ui') + path.sep;

function* walk(dir) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) yield* walk(p);
    else if (/\.(tsx?|css)$/.test(e.name)) yield p;
  }
}

// Only class strings and CSS are checked for utilities; plain prose in JSX text is ignored.
const CLASS_STRING = /(?:className|class)=\{?[`'"]([^`'"]*)[`'"]|cn\(([^)]*)\)|cva\(\s*([`'"][\s\S]*?)\{/g;

const findings = [];
const report = (file, line, rule, text) => findings.push(`${path.relative(process.cwd(), file)}:${line}  ${rule}  ${text.trim().slice(0, 100)}`);

for (const file of walk(root)) {
  const isTokens = file === TOKENS;
  const isUi = file.startsWith(UI);
  const src = fs.readFileSync(file, 'utf8');
  const lines = src.split('\n');
  lines.forEach((text, i) => {
    const n = i + 1;
    if (/^\s*(\/\/|\*|\/\*|\{\/\*)/.test(text)) return; // comments describe rules; they are not code
    if (!isTokens) {
      if (/(['"`]\s*|:\s*|\[)#[0-9a-fA-F]{3,8}\b/.test(text)) report(file, n, 'tokens-only', text);
      if (/\b(rgba?|hsla?|oklch)\(/.test(text)) report(file, n, 'tokens-only', text);
      if (/z-index/.test(text) || /(^|[\s'"`])-?z-\d+/.test(text)) report(file, n, 'z-index', text);
      if (/!important/.test(text)) report(file, n, 'important', text);
      if (/\b(h|min-h|max-h)-screen\b|100vh/.test(text)) report(file, n, '100vh', text);
    }
    if (!isTokens && /backdrop-filter|backdrop-blur|\bblur-|filter:\s*blur|WebGL|getContext\(['"]webgl/.test(text)) report(file, n, 'glass', text);
    if (/transition-all\b|transition:\s*all|transition-property:\s*all/.test(text)) report(file, n, 'transition-all', text);
    if (!isUi && !isTokens) {
      if (/createPortal/.test(text)) report(file, n, 'overlay', text);
      if (/position:\s*fixed/.test(text) || /(^|[\s'"`])fixed(\s|['"`])/.test(text)) report(file, n, 'overlay', text);
      if (/style=\{\{[^}]*(color|background|zIndex|position)/.test(text)) report(file, n, 'inline-style', text);
    }
  });
  // Arbitrary values inside class strings: `foo-[...]` not followed by ':' (a variant).
  if (!isTokens) {
    let m;
    CLASS_STRING.lastIndex = 0;
    while ((m = CLASS_STRING.exec(src))) {
      const cls = m[1] ?? m[2] ?? m[3] ?? '';
      const re = /(?:^|[\s'"`:])([a-z][\w-]*-\[[^\]]+\])(?![:/])/g;
      let a;
      while ((a = re.exec(cls))) {
        const line = src.slice(0, m.index).split('\n').length;
        report(file, line, 'arbitrary-value', a[1]);
      }
      // Tailwind's important modifier (`!flex`, `flex!`).
      if (/(?:^|\s)![a-z]|[a-z0-9]!(?:\s|$)/.test(cls)) report(file, src.slice(0, m.index).split('\n').length, 'important', cls);
      // #3993: an @container flex/grid element inside a CSS Grid needs min-w-0 or nowrap/truncate children stretch the column.
      if (/(?:^|\s)@container(?:\s|$)/.test(cls) && /(?:^|\s)(?:flex|grid)(?:\s|$)/.test(cls) && !/(?:^|\s)min-w-0(?:\s|$)/.test(cls)) {
        report(file, src.slice(0, m.index).split('\n').length, 'container-min-w', cls);
      }
    }
  }
}

if (findings.length) {
  console.error(findings.join('\n'));
  console.error(`\nlint:v2 — ${findings.length} finding(s). Put values in src/v2/tokens.css and use the generated utility.`);
  process.exit(1);
}
console.log('lint:v2 — clean');
