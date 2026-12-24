// UI v2: runs before the page paints, including when storage is unavailable, so a person who chose light (or a theme, or custom colours)
// never sees a flash of the dark default. It reads the same per-browser choices the Settings page writes (src/v2/lib/persist.ts keys
// `noevia.v2.theme` and `noevia.v2.appearance`) and sets the same attributes the app's theme effect sets (src/v2/shell/theme.ts), so
// React finds the page already right. With no saved theme, or one it cannot read, the page opens dark with true black (owner default).
(() => {
  const root = document.documentElement;
  const read = (key) => { try { const raw = localStorage.getItem('noevia.v2.' + key); return raw === null ? null : JSON.parse(raw); } catch { return null; } };
  const choice = ['system', 'light', 'dark'].includes(read('theme')) ? read('theme') : 'dark';
  const stored = read('appearance');
  const appearance = stored && typeof stored === 'object' ? stored : {};
  let systemLight = false;
  try { systemLight = !!matchMedia('(prefers-color-scheme: light)').matches; } catch { /* no media queries: dark */ }
  const hex = (v) => { const m = /^#?([0-9a-f]{6})$/i.exec(String(v || '').trim()); return m ? [0, 2, 4].map((i) => parseInt(m[1].slice(i, i + 2), 16)) : null; };
  const luminance = (rgb) => { const [r, g, b] = rgb.map((c) => { const x = c / 255; return x <= 0.03928 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4; }); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
  const custom = appearance.custom && typeof appearance.custom === 'object' ? appearance.custom : null;
  const bg = custom && hex(custom.bg);
  let theme = choice === 'system' ? (systemLight ? 'light' : 'dark') : choice;
  if (bg) {
    theme = luminance(bg) > 0.4 ? 'light' : 'dark';
    root.dataset.custom = 'on';
    for (const key of ['bg', 'surface', 'text', 'accent']) if (hex(custom[key])) root.style.setProperty('--' + key, custom[key]);
  } else if (typeof appearance.preset === 'string' && /^[a-z0-9-]+$/.test(appearance.preset) && appearance.preset !== 'burgundy') {
    root.dataset.preset = appearance.preset;
  }
  root.dataset.theme = theme;
  // The font set (theme.ts FONT_SETS and resolveAppearance: the same table and the same rule). Its files are asked for now, before the page paints.
  const sets = { soft: ['onest', 'kodchasan', 'suse'], onest: ['onest', 'plain', 'suse'], suse: ['suse', 'plain', 'suse'], classic: ['inter', 'fraunces', 'jetbrains'], mix: null };
  const own = [['fontUi', 'inter'], ['fontDisplay', 'fraunces'], ['fontMono', 'jetbrains']];
  const font = Object.hasOwn(sets, String(appearance.font)) ? appearance.font : own.every(([k, d]) => (appearance[k] ?? d) === d) ? 'soft' : 'mix';
  own.forEach(([k, d], i) => { const v = sets[font] ? sets[font][i] : appearance[k] ?? d; if (/^[a-z0-9-]+$/.test(String(v))) root.dataset[k] = v; });
  for (const link of document.querySelectorAll('link[rel="font-of-set"]')) if (link.dataset.set.split(' ').includes(font === 'mix' ? 'classic' : font)) link.rel = 'preload';
  for (const [key, attribute] of [['ambient', 'ambient'], ['radius', 'radius']]) {
    if (typeof appearance[key] === 'string' && /^[a-z0-9-]+$/.test(appearance[key])) root.dataset[attribute] = appearance[key];
  }
  if (appearance.reduceMotion === true) root.dataset.motion = 'reduce';
  // The chosen logo (src/v2/lib/logo-style.ts): its drawings, the tab icon, and the icon and manifest a phone takes when the app is added.
  const logo = read('logo') === 'phases' ? 'phases' : 'planet';
  root.dataset.logo = logo;
  for (const link of document.querySelectorAll('link[href*="/v2-assets/logo/"]')) {
    if (logo !== 'planet') link.setAttribute('href', link.getAttribute('href').replace('/logo/planet/', '/logo/' + logo + '/'));
  }
  // True black (dark only): tokens.css `[data-oled]` takes the page and surface colours, so picked bg/surface are not set inline.
  // On by default; an appearance saved before that default (no boolean) with custom colours keeps its own background (theme.ts resolveAppearance).
  const trueBlack = typeof appearance.trueBlack === 'boolean' ? appearance.trueBlack : !custom;
  const oled = trueBlack && theme === 'dark';
  if (oled) { root.dataset.oled = 'on'; root.style.removeProperty('--bg'); root.style.removeProperty('--surface'); }
  // The browser's own chrome (address bar, installed-app title bar) follows the chosen theme, not only the device's.
  // The page colour of each theme (tokens.css has them; the stylesheet may not be here yet, and tests/client/v2-front-door.test.cjs holds the two together).
  const pages = {
    light: { burgundy: '#fff8f9', cobalt: '#f8faff', terracotta: '#fff9f6', pine: '#f6fcf9', slate: '#f5fbfd', violet: '#faf9fe', espresso: '#fef9f4', rose: '#fef8fa', graphite: '#fafafa', matcha: '#f9fbf3' },
    dark: { burgundy: '#180609', cobalt: '#060e1f', terracotta: '#200f09', pine: '#04110b', slate: '#101b1f', violet: '#10081d', espresso: '#100c06', rose: '#201318', graphite: '#191919', matcha: '#131708' },
  };
  const chrome = oled ? '#000000' : bg ? custom.bg : pages[theme][root.dataset.preset || 'burgundy'] || pages[theme].burgundy;
  for (const meta of document.querySelectorAll('meta[name="theme-color"]')) meta.setAttribute('content', chrome);
})();
