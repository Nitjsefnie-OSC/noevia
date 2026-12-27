'use strict';
// Reads the colour tokens in src/v2/tokens.css the way a browser would for one theme (dark, light or true black) and one preset, so a test can measure
// contrast between tokens that are written as color-mix(in oklab, …) of other tokens. Only what tokens.css uses is supported: hex colours, var(--x),
// transparent, and color-mix(in oklab, <colour> [p%], <colour> [p%]). A colour with alpha is composited over a backdrop in sRGB, as a browser paints it.
const fs = require('node:fs');
const path = require('node:path');

const TOKENS = path.join(__dirname, '..', '..', 'src', 'v2', 'tokens.css');

function rulesOf(css) {
  // Comments and statement at-rules (@import, @custom-variant) go first: left in, they would be glued to the front of the first selector, which would then
  // never be found as ':root' (and the base block, the one every theme starts from, would only apply to dark).
  const text = css.replace(/\/\*[\s\S]*?\*\//g, '').replace(/@[\w-]+[^;{}]*;/g, '');
  const rules = [];
  const re = /([^{}]+)\{([^{}]*)\}/g;
  let m;
  while ((m = re.exec(text))) {
    const selectors = m[1].split(',').map((s) => s.replace(/\s+/g, ' ').trim());
    const decls = {};
    for (const d of m[2].split(';')) {
      const i = d.indexOf(':');
      if (i < 0) continue;
      const name = d.slice(0, i).trim();
      if (name.startsWith('--')) decls[name] = d.slice(i + 1).trim();
    }
    rules.push({ selectors, decls });
  }
  return rules;
}

/**
 * The custom properties on the root element for `mode` ('dark' | 'light'), `preset` and `oled` (true black, dark only), in cascade order.
 * A Theme Studio palette passes `custom: true` (no preset block, the :root[data-custom] block instead, and [data-accent-fg="dark"] when `accentFgDark`)
 * and `inline`, the properties theme.ts sets on the root element (a null value is not set), which win over every stylesheet rule.
 */
function rootVars({ mode, preset = 'burgundy', oled = false, custom = false, accentFgDark = false, inline = {}, css = fs.readFileSync(TOKENS, 'utf8') }) {
  const rules = rulesOf(css);
  const wanted = [
    [':root'],
    [`[data-theme="${mode}"]`],
    // Burgundy, the default, is the absence of a preset.
    ...(custom ? [] : [[preset === 'burgundy' ? `[data-theme="${mode}"]:not([data-preset]):not([data-custom])` : `[data-theme="${mode}"][data-preset="${preset}"]`]]),
    // :root[data-custom] has the lower specificity of the two, so true black (below) wins where both set a property.
    ...(custom ? [[':root[data-custom]']] : []),
    ...(oled ? [[`:root[data-theme="${mode}"][data-oled]`]] : []),
    ...(oled && custom ? [[`:root[data-theme="${mode}"][data-oled][data-custom]`]] : []),
    ...(custom && accentFgDark ? [[':root[data-custom][data-accent-fg="dark"]']] : []),
  ];
  const vars = {};
  for (const [sel] of wanted) for (const r of rules) if (r.selectors.includes(sel)) Object.assign(vars, r.decls);
  for (const [k, v] of Object.entries(inline)) if (v != null) vars[k] = v;
  return vars;
}

// ---- colour maths (CSS Color 4: oklab interpolation) ----
const toLinear = (c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
const fromLinear = (c) => (c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055);
function toOklab([r, g, b]) {
  const [R, G, B] = [r, g, b].map((v) => toLinear(v / 255));
  const l = Math.cbrt(0.4122214708 * R + 0.5363325363 * G + 0.0514459929 * B);
  const m = Math.cbrt(0.2119034982 * R + 0.6806995451 * G + 0.1073969566 * B);
  const s = Math.cbrt(0.0883024619 * R + 0.2817188376 * G + 0.6299787005 * B);
  return [0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s, 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s, 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s];
}
function fromOklab([L, a, b]) {
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const lin = [4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s, -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s, -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s];
  return lin.map((v) => Math.min(255, Math.max(0, fromLinear(Math.min(1, Math.max(0, v))) * 255)));
}
const hex = (h) => {
  if (!/^#(?:[0-9a-f]{3}|[0-9a-f]{6}|[0-9a-f]{8})$/i.test(h)) throw new Error(`not a colour: ${h}`); // half a colour once passed for a whole one, and a missing share for 50 %
  const x = h.replace('#', ''); const n = x.length === 3 ? [...x].map((c) => c + c).join('') : x.slice(0, 6); return { rgb: [0, 2, 4].map((i) => parseInt(n.slice(i, i + 2), 16)), alpha: x.length === 8 ? parseInt(x.slice(6, 8), 16) / 255 : 1 }; };

/** Splits "a, b, c" at the commas outside brackets. */
function splitTop(s) {
  const out = []; let depth = 0; let cur = '';
  for (const ch of s) {
    if (ch === '(') depth += 1; if (ch === ')') depth -= 1;
    if (ch === ',' && depth === 0) { out.push(cur.trim()); cur = ''; } else cur += ch;
  }
  out.push(cur.trim());
  return out;
}

/** { rgb: [r,g,b] (0-255), alpha } for a token value. */
function resolve(value, vars, seen = []) {
  const v = value.trim();
  if (v === 'transparent') return { rgb: [0, 0, 0], alpha: 0, transparent: true };
  if (v.startsWith('#')) return hex(v);
  let m = /^var\((--[\w-]+)\)$/.exec(v);
  if (m) {
    if (seen.includes(m[1]) || !(m[1] in vars)) throw new Error(`cannot resolve ${m[1]}`);
    return resolve(vars[m[1]], vars, [...seen, m[1]]);
  }
  m = /^color-mix\((.*)\)$/s.exec(v);
  if (m) {
    const [space, ...stops] = splitTop(m[1]);
    if (space !== 'in oklab' || stops.length !== 2) throw new Error(`unsupported colour: ${v}`);
    const parsed = stops.map((st) => {
      const pm = /^(.*?)(?:\s+([\d.]+)%)?$/s.exec(st.trim());
      return { colour: resolve(pm[1], vars, seen), pct: pm[2] == null ? null : Number(pm[2]) };
    });
    let [p1, p2] = [parsed[0].pct, parsed[1].pct];
    if (p1 == null && p2 == null) { p1 = 50; p2 = 50; } else if (p1 == null) p1 = 100 - p2; else if (p2 == null) p2 = 100 - p1;
    const sum = p1 + p2;
    const [w1, w2] = [p1 / sum, p2 / sum];
    const alpha = (sum < 100 ? sum / 100 : 1) * (parsed[0].colour.alpha * w1 + parsed[1].colour.alpha * w2);
    // A transparent stop carries no colour of its own (premultiplied): the mix is the other colour with less opacity.
    const [c1, c2] = parsed.map((p) => p.colour);
    let lab;
    if (c1.transparent && !c2.transparent) lab = toOklab(c2.rgb);
    else if (c2.transparent && !c1.transparent) lab = toOklab(c1.rgb);
    else { const [a, b] = [toOklab(c1.rgb), toOklab(c2.rgb)]; lab = a.map((x, i) => x * w1 + b[i] * w2); }
    return { rgb: fromOklab(lab), alpha };
  }
  throw new Error(`unsupported colour: ${v}`);
}

const over = (top, back) => ({ rgb: top.rgb.map((c, i) => c * top.alpha + back.rgb[i] * (1 - top.alpha)), alpha: 1 });
const luminance = ({ rgb }) => { const [r, g, b] = rgb.map((c) => toLinear(Math.round(c) / 255)); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
const contrastOf = (a, b) => { const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };

/** A colour as a list of filter functions makes it: `brightness(0.5)`, `contrast(0.5) brightness(1.5)`, `saturate(1.4)`. */
function filtered(c, list) {
  let rgb = c.rgb; const to = (v) => Math.min(255, Math.max(0, v));
  for (const [, f, n] of list.matchAll(/(brightness|contrast|saturate)\(([\d.]+)\)/g)) {
    const k = Number(n); const [r, g, b] = rgb;
    if (f === 'brightness') rgb = rgb.map((v) => to(v * k)); else if (f === 'contrast') rgb = rgb.map((v) => to((v - 127.5) * k + 127.5));
    else rgb = [(0.213 + 0.787 * k) * r + (0.715 - 0.715 * k) * g + (0.072 - 0.072 * k) * b, (0.213 - 0.213 * k) * r + (0.715 + 0.285 * k) * g + (0.072 - 0.072 * k) * b, (0.213 - 0.213 * k) * r + (0.715 - 0.715 * k) * g + (0.072 + 0.928 * k) * b].map(to);
  }
  return { rgb, alpha: 1 };
}

module.exports = { filtered, rootVars, resolve, over, luminance, contrastOf, TOKENS };
