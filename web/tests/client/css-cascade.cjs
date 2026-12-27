'use strict';
// Which rule of tokens.css wins for an element, worked out the way a browser does it: @media, @layer, how specific a selector is, and the order. jsdom reads neither nested
// rules nor @supports, and a look at the text of a rule does not show that a stronger one stands somewhere else (it happened twice with Transparency).
const fs = require('node:fs');
const path = require('node:path');
const { transform } = require('lightningcss');
const postcss = require('postcss');

/** "a, b(c, d)" at the commas outside brackets. */
function split(s) {
  const out = []; let depth = 0; let cur = '';
  for (const ch of s) { if (/[([]/.test(ch)) depth += 1; if (/[)\]]/.test(ch)) depth -= 1; if (ch === ',' && depth === 0) { out.push(cur.trim()); cur = ''; } else cur += ch; }
  return [...out, cur.trim()].filter(Boolean);
}
const more = (a, b) => a[0] - b[0] || a[1] - b[1] || a[2] - b[2];
/** [ids, classes, types] of one selector. :is, :not and :has count as the strongest thing in them, :where as nothing. */
function specificity(sel) {
  const n = [0, 0, 0]; let rest = sel.replace(/"[^"]*"/g, '""');
  for (let m; (m = /:(is|not|has|where|nth-child|nth-last-child)\(/.exec(rest));) {
    let end = m.index + m[0].length; for (let depth = 1; depth > 0; end += 1) { if (rest[end] === '(') depth += 1; if (rest[end] === ')') depth -= 1; }
    const inside = rest.slice(m.index + m[0].length, end - 1);
    if (m[1].startsWith('nth')) n[1] += 1; else if (m[1] !== 'where') { const top = split(inside).map(specificity).sort(more).pop(); top.forEach((x, i) => { n[i] += x; }); }
    rest = `${rest.slice(0, m.index)}${rest.slice(end)}`;
  }
  const take = (re, i) => { rest = rest.replace(re, () => { n[i] += 1; return ' '; }); };
  take(/::[\w-]+/g, 2); take(/\[[^\]]*\]/g, 1); take(/#[\w-]+/g, 0); take(/\.(?:\\.|[\w-])+/g, 1); take(/:[\w-]+(?:\([^)]*\))?/g, 1); take(/[a-z][\w-]*/gi, 2);
  return n;
}

let rules;
function read() {
  if (rules) return rules;
  const file = path.join(__dirname, '../../src/v2/tokens.css');
  const flat = transform({ filename: file, code: fs.readFileSync(file), targets: { chrome: 100 << 16 }, errorRecovery: true }).code.toString();
  rules = [];
  postcss.parse(flat).walkRules((r) => {
    const media = []; let layer = false;
    for (let p = r.parent; p && p.type !== 'root'; p = p.parent) { if (p.name === 'media') media.push(p.params); else if (p.name === 'layer') layer = true; else if (p.name !== 'supports') return; }
    const decls = {}; r.each((d) => { if (d.type === 'decl') { decls[d.prop] = d.value; if (d.prop === 'background') decls['background-color'] = d.value; } });
    for (const sel of split(r.selector)) rules.push({ sel, media, layer, decls, weight: specificity(sel), at: rules.length });
  });
  return rules;
}
/** The value of `prop` on `el`, and the selector that sets it. `media`: the features that are on, as they are written: "(forced-colors: active)". */
function winner(el, prop, media = []) {
  const all = read().filter((r) => prop in r.decls && r.media.every((q) => media.some((m) => q.replace(/\s/g, '') === m.replace(/\s/g, ''))) && !/::/.test(r.sel) && (() => { try { return el.matches(r.sel); } catch { return false; } })());
  all.sort((a, b) => Number(b.layer) - Number(a.layer) || more(a.weight, b.weight) || a.at - b.at);
  const top = all.pop(); return top ? { value: top.decls[prop], sel: top.sel } : null;
}
module.exports = { winner, specificity, rules: read };
