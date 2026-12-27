"use strict";
// #4138: Theme Studio swatches and hex fields must resolve every built-in preset (light and dark),
// including --surface values defined with color-mix(in oklab, ...) in tokens.css.
const test = require("node:test");
const assert = require("node:assert/strict");
const { startServer, withDom, json } = require("./v2-dom-harness.cjs");
const { rootVars, resolve } = require("./css-color-eval.cjs");

let server;
let theme;
test.before(async () => {
  server = await startServer();
  theme = await server.ssrLoadModule("/src/v2/shell/theme.ts");
});
test.after(async () => { await server.close(); });

function toHexRgb(rgb) {
  return "#" + rgb.map((v) => Math.round(Math.max(0, Math.min(255, v))).toString(16).padStart(2, "0")).join("");
}

function rgbDist(a, b) {
  const pa = theme.parseHex(a);
  const pb = theme.parseHex(b);
  assert.ok(pa && pb, `expected hex pair, got ${a} and ${b}`);
  return Math.max(Math.abs(pa[0] - pb[0]), Math.abs(pa[1] - pb[1]), Math.abs(pa[2] - pb[2]));
}

function stubPresetStyles(d) {
  const origWin = d.w.getComputedStyle.bind(d.w);
  const origGlobal = globalThis.getComputedStyle;
  const wrapped = (el) => {
    if (el && el.dataset && el.dataset.theme) {
      const mode = el.dataset.theme;
      const preset = el.dataset.preset || "burgundy";
      const vars = rootVars({ mode, preset, oled: el.dataset.black !== undefined });
      return {
        getPropertyValue: (prop) => vars[prop] || "",
        color: "rgb(200, 100, 50)",
        backgroundColor: "rgba(0, 0, 0, 0)",
      };
    }
    return origWin(el);
  };
  d.w.getComputedStyle = wrapped;
  globalThis.getComputedStyle = wrapped;
  return () => {
    d.w.getComputedStyle = origWin;
    globalThis.getComputedStyle = origGlobal;
  };
}

test("normalizeColor resolves hex, rgb, color(srgb), oklab, and color-mix(in oklab, ...)", () => {
  assert.equal(theme.normalizeColor("#D97A8B"), "#d97a8b");
  assert.equal(theme.normalizeColor("rgb(12, 16, 24)"), "#0c1018");
  assert.equal(theme.normalizeColor("rgb(12 16 24 / 1)"), "#0c1018");
  assert.equal(theme.normalizeColor("rgba(12, 16, 24, 0.5)"), "#0c1018");
  assert.equal(theme.normalizeColor("color(srgb 0.5 0.25 1)"), "#8040ff");
  assert.equal(theme.normalizeColor("oklab(0.5 0 0)"), "#636363");
  assert.equal(theme.normalizeColor("oklab(50% 0 0)"), "#636363");
  const mixed = theme.normalizeColor("color-mix(in oklab, #0c1018 95%, #edf1f8)");
  assert.ok(mixed && /^#[0-9a-f]{6}$/.test(mixed), `expected #rrggbb from color-mix, got ${mixed}`);
  const expected = toHexRgb(resolve("color-mix(in oklab, #0c1018 95%, #edf1f8)", {}).rgb);
  assert.ok(rgbDist(mixed, expected) <= 1, `mixed ${mixed} should match ${expected}`);
  const withVar = theme.normalizeColor(
    "color-mix(in oklab, var(--bg) 95%, var(--text))",
    (name) => ({ "--bg": "#0c1018", "--text": "#edf1f8" }[name] || ""),
  );
  assert.equal(withVar, mixed);
  assert.equal(theme.normalizeColor("not-a-color"), null);
});

test("toHex and normalizeColor reject non-finite, unclosed, transparent, and invalid inputs", () => {
  assert.equal(theme.toHex([NaN, 0, 0]), null);
  assert.equal(theme.toHex([0, Infinity, 0]), null);
  assert.equal(theme.toHex([0, 0, -Infinity]), null);

  // Missing closing parenthesis
  assert.equal(theme.normalizeColor("rgb(12, 16, 24"), null);
  assert.equal(theme.normalizeColor("rgb(12 16 24 / 1"), null);
  assert.equal(theme.normalizeColor("color(srgb 0.5 0.25 1"), null);
  assert.equal(theme.normalizeColor("oklab(0.5 0 0"), null);

  // Non-finite numbers
  assert.equal(theme.normalizeColor("rgb(1e999, 0, 0)"), null);
  assert.equal(theme.normalizeColor("color(srgb NaN 0 0)"), null);
  assert.equal(theme.normalizeColor("oklab(NaN 0 0)"), null);
  assert.equal(theme.normalizeColor("oklab(Infinity 0 0)"), null);

  // Fully transparent inputs -> null
  assert.equal(theme.normalizeColor("transparent"), null);
  assert.equal(theme.normalizeColor("rgba(12, 16, 24, 0)"), null);
  assert.equal(theme.normalizeColor("rgb(12 16 24 / 0)"), null);
  assert.equal(theme.normalizeColor("rgb(12 16 24 / 0%)"), null);
  assert.equal(theme.normalizeColor("color(srgb 1 0 0 / 0)"), null);
  assert.equal(theme.normalizeColor("oklab(0.5 0 0 / 0)"), null);

  // var() fallback (blank resolved value and no resolver) + cycle detection
  assert.equal(theme.normalizeColor("var(--missing, #112233)"), "#112233");
  assert.equal(theme.normalizeColor("var(--blank, #112233)", () => "   "), "#112233");
  assert.equal(
    theme.normalizeColor("var(--a)", (name) => (name === "--a" ? "var(--b)" : "var(--a)")),
    null,
  );
  assert.equal(
    theme.normalizeColor("var(--self, #112233)", (name) => (name === "--self" ? "var(--self)" : "")),
    null,
  );

  // color-mix() percentage rules and <pct> <color> order
  assert.equal(theme.normalizeColor("color-mix(in oklab, #ffffff 110%, #000000)"), null);
  assert.equal(theme.normalizeColor("color-mix(in oklab, #ffffff -10%, #000000)"), null);
  assert.equal(theme.normalizeColor("color-mix(in oklab, #ffffff 0%, #000000 0%)"), null);
  const pctFirst = theme.normalizeColor("color-mix(in oklab, 80% #0c1018, 20% #edf1f8)");
  const pctLast = theme.normalizeColor("color-mix(in oklab, #0c1018 80%, #edf1f8 20%)");
  assert.ok(pctFirst && /^#[0-9a-f]{6}$/.test(pctFirst));
  assert.equal(pctFirst, pctLast);
  const under100 = theme.normalizeColor("color-mix(in oklab, #ff0000 30%, #0000ff 30%)");
  const equal50 = theme.normalizeColor("color-mix(in oklab, #ff0000 50%, #0000ff 50%)");
  assert.ok(under100 && /^#[0-9a-f]{6}$/.test(under100));
  assert.equal(under100, equal50);
});

test("readPresetColors probe fallback returns null for unset or transparent tokens, never inherited text color", async () => {
  await withDom(server, { role: "admin", hash: "#/settings/appearance", handler: () => json({}, 404) }, async (d) => {
    const { readPresetColors } = await d.ssr("/src/v2/shell/theme.ts");
    const origWin = d.w.getComputedStyle.bind(d.w);
    const origGlobal = globalThis.getComputedStyle;
    const wrapped = (el) => {
      if (el && el.dataset && el.dataset.theme) {
        return {
          getPropertyValue: (prop) => (prop === "--surface" ? "transparent" : prop === "--bg" ? "" : "#112233"),
          color: "rgb(200, 100, 50)",
          backgroundColor: "rgba(0, 0, 0, 0)",
        };
      }
      return origWin(el);
    };
    d.w.getComputedStyle = wrapped;
    globalThis.getComputedStyle = wrapped;
    try {
      assert.equal(readPresetColors("burgundy", "dark", false), null);
    } finally {
      d.w.getComputedStyle = origWin;
      globalThis.getComputedStyle = origGlobal;
    }
  });
});

test("readPresetColors resolves all 4 tokens for every built-in preset in light and dark modes", async () => {
  await withDom(server, { role: "admin", hash: "#/settings/appearance", handler: () => json({}, 404) }, async (d) => {
    const { PRESETS, CUSTOM_KEYS, readPresetColors } = await d.ssr("/src/v2/shell/theme.ts");
    const restore = stubPresetStyles(d);
    try {
      for (const mode of ["dark", "light"]) {
        for (const preset of PRESETS) {
          const colors = readPresetColors(preset.id, mode);
          assert.ok(colors, `readPresetColors(${preset.id}, ${mode}) must not return null`);
          const vars = rootVars({ mode, preset: preset.id });
          for (const k of CUSTOM_KEYS) {
            assert.match(colors[k], /^#[0-9a-f]{6}$/, `${preset.id}/${mode} --${k} must be #rrggbb, got ${colors[k]}`);
            const expected = toHexRgb(resolve(vars[`--${k}`], vars).rgb);
            assert.ok(
              rgbDist(colors[k], expected) <= 1,
              `${preset.id}/${mode} --${k}: got ${colors[k]}, expected ${expected}`,
            );
          }
          if (mode === "dark") {
            const oledColors = readPresetColors(preset.id, "dark", true);
            assert.ok(oledColors, `readPresetColors(${preset.id}, dark, true) must not return null`);
            assert.equal(oledColors.bg, "#000000");
            assert.notEqual(oledColors.surface, "#000000", `${preset.id}/dark/oled surface must step up from black`);
            const oledVars = rootVars({ mode: "dark", preset: preset.id, oled: true });
            const expectedSurface = toHexRgb(resolve(oledVars["--surface"], oledVars).rgb);
            assert.ok(
              rgbDist(oledColors.surface, expectedSurface) <= 1,
              `${preset.id}/dark/oled --surface: got ${oledColors.surface}, expected ${expectedSurface}`,
            );
          }
        }
      }
    } finally {
      restore();
    }
  });
});

test("AppearancePane populates all 4 Theme Studio swatches and hex inputs for every built-in preset", async () => {
  await withDom(server, { role: "admin", hash: "#/settings/appearance", handler: () => json({}, 404) }, async (d) => {
    const { SettingsPage } = await d.ssr("/src/v2/shell/SettingsPage.tsx");
    const { useTheme, PRESETS } = await d.ssr("/src/v2/shell/theme.ts");
    const { useLayout } = await d.ssr("/src/v2/shell/layout.ts");
    const restore = stubPresetStyles(d);
    try {
      const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
      await d.mount(d.React.createElement(Host));
      await d.settle(80);

      const checkInputs = (label) => {
        const swatches = [...d.w.document.querySelectorAll("input[type=\"color\"]")];
        const hexInputs = [...d.w.document.querySelectorAll("input[aria-label$=\"hex value\"]")];
        assert.equal(swatches.length, 4, `${label}: expected 4 color swatches`);
        assert.equal(hexInputs.length, 4, `${label}: expected 4 hex inputs`);
        for (let i = 0; i < 4; i++) {
          assert.match(swatches[i].value, /^#[0-9a-f]{6}$/, `${label}: swatch[${i}] invalid "${swatches[i].value}"`);
          assert.equal(hexInputs[i].value, swatches[i].value, `${label}: hex[${i}] must equal swatch[${i}]`);
        }
        assert.ok(swatches.some((s) => s.value !== "#000000"), `${label}: swatches must not all be black`);
      };

      const presetButtons = () => [...d.w.document.querySelectorAll("button.swatch")];
      assert.equal(presetButtons().length, PRESETS.length, "expected one swatch button per built-in preset");

      for (const mode of ["dark", "light"]) {
        const modeBtn = d.q(`[data-theme-choice="${mode}"]`);
        assert.ok(modeBtn, `${mode} mode button present`);
        await d.click(modeBtn);
        await d.settle(40);
        for (let idx = 0; idx < PRESETS.length; idx++) {
          const btn = presetButtons()[idx];
          assert.ok(btn, `preset button ${PRESETS[idx].id} present`);
          await d.click(btn);
          await d.settle(20);
          checkInputs(`${PRESETS[idx].id} (${mode})`);
        }
      }
    } finally {
      restore();
    }
  });
});

test("an own background in dark switches True Black off where it can be seen; another theme keeps the switch as it is, and an edit in light never flips it", async () => {
  await withDom(server, { role: "admin", hash: "#/settings/appearance", handler: () => json({}, 404) }, async (d) => {
    const { SettingsPage } = await d.ssr("/src/v2/shell/SettingsPage.tsx");
    const { useTheme } = await d.ssr("/src/v2/shell/theme.ts");
    const { useLayout } = await d.ssr("/src/v2/shell/layout.ts");
    const restore = stubPresetStyles(d);
    try {
      const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
      await d.mount(d.React.createElement(Host));
      await d.settle(80);

      const trueBlackSwitch = () => d.q("[data-testid=\"settings-true-black\"]");
      assert.equal(trueBlackSwitch().getAttribute("aria-checked"), "true", "True Black starts enabled in dark mode");
      assert.equal(d.w.document.documentElement.dataset.oled, "on");

      // Edit background colour in dark mode
      const bgHex = () => d.w.document.querySelectorAll("input[aria-label$=\"hex value\"]")[0];
      await d.setValue(bgHex(), "#182030");
      await d.settle(40);
      assert.equal(trueBlackSwitch().getAttribute("aria-checked"), "false", "the own background would not be seen under it");
      assert.equal(d.w.document.documentElement.dataset.oled, undefined);
      await d.click(trueBlackSwitch());
      await d.settle(40);
      assert.equal(trueBlackSwitch().getAttribute("aria-checked"), "true", "and it can be switched on again");

      // Pick another preset -> True Black stays on
      const presetBtns = [...d.w.document.querySelectorAll("button.swatch")];
      await d.click(presetBtns[1]);
      await d.settle(40);
      assert.equal(trueBlackSwitch().getAttribute("aria-checked"), "true", "picking another preset keeps True Black");
      assert.equal(d.w.document.documentElement.dataset.oled, "on");

      // Switch to Light mode, edit background colour -> must not flip dark-mode trueBlack
      await d.click(d.q("[data-theme-choice=\"light\"]"));
      await d.settle(40);
      assert.equal(d.w.document.documentElement.dataset.oled, undefined);
      await d.setValue(bgHex(), "#f2efe9");
      await d.settle(40);
      assert.equal(trueBlackSwitch().getAttribute("aria-checked"), "false", "light has no True Black, and says so");
      assert.equal(JSON.parse(d.w.localStorage.getItem("noevia.v2.appearance")).trueBlack, true, "editing in light mode must never flip trueBlack");

      // Switch back to Dark mode -> True Black is restored
      await d.click(d.q("[data-theme-choice=\"dark\"]"));
      await d.settle(40);
      assert.equal(trueBlackSwitch().getAttribute("aria-checked"), "true");
      assert.equal(d.w.document.documentElement.dataset.oled, "on");
    } finally {
      restore();
    }
  });
});

// "True black is kinda broken" (Dec 24, 2026): changing only the accent stored the black on screen as an own background.
const DARK = (preset) => { const v = rootVars({ mode: "dark", preset }); return Object.fromEntries(["bg", "surface", "text", "accent"].map((k) => [k, toHexRgb(resolve(v[`--${k}`], v).rgb)])); };
async function colors(d, appearance) {
  d.w.localStorage.setItem("noevia.v2.theme", JSON.stringify("dark")); d.w.localStorage.setItem("noevia.v2.appearance", JSON.stringify(appearance));
  const { SettingsPage } = await d.ssr("/src/v2/shell/SettingsPage.tsx"); const { useTheme } = await d.ssr("/src/v2/shell/theme.ts"); const { useLayout } = await d.ssr("/src/v2/shell/layout.ts");
  await d.mount(d.React.createElement(() => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} }))); await d.settle(80);
  const root = d.w.document.documentElement;
  return { root, line: (i) => d.w.document.querySelectorAll('input[aria-label$="hex value"]')[i], black: () => d.q('[data-testid="settings-true-black"]'), look: () => JSON.parse(d.w.localStorage.getItem("noevia.v2.appearance")), shown: () => Object.fromEntries(["bg", "surface", "text", "accent"].map((k) => [k, root.style.getPropertyValue(`--${k}`)])) };
}
for (const [i, key, hex] of [[0, "bg", "#24303a"], [1, "surface", "#345566"], [2, "text", "#e0ffd0"], [3, "accent", "#33aa55"]])
  test(`one own colour on True black, then True black off: only ${key} is stored as picked, the rest is the theme's own dark`, async () => {
    await withDom(server, { role: "admin", hash: "#/settings/appearance", handler: () => json({}, 404) }, async (d) => {
      const restore = stubPresetStyles(d);
      try {
        const p = await colors(d, { preset: "cobalt", trueBlack: true });
        await d.setValue(p.line(i), hex); await d.settle(40);
        assert.deepEqual(p.look().custom.own, [key]); assert.notEqual(p.look().custom.bg, "#000000");
        if (key === "bg") assert.equal(p.black().getAttribute("aria-checked"), "false", "it switched itself off");
        else { assert.equal(p.root.dataset.oled, "on", "the page is still black"); if (key === "surface") assert.equal(p.shown().surface, hex, "a card colour shows on black"); await d.click(p.black()); await d.settle(40); }
        assert.equal(p.root.dataset.oled, undefined); assert.deepEqual(p.shown(), { ...DARK("cobalt"), [key]: hex });
      } finally { restore(); }
    });
  });

test("a palette saved with that fault gets its theme's page back; one that cannot be told, and one with a page of its own, stay as they are", async () => {
  const v = rootVars({ mode: "dark", preset: "cobalt", oled: true }); const was = Object.fromEntries(["bg", "surface", "text", "accent"].map((k) => [k, toHexRgb(resolve(v[`--${k}`], v).rgb)]));
  for (const [custom, page] of [[{ ...was, accent: "#33aa55" }, DARK("cobalt").bg], [{ ...was, text: "#e0ffd0", accent: "#33aa55" }, DARK("cobalt").bg], [{ bg: "#000000", surface: "#111111", text: "#e0ffd0", accent: "#33aa55" }, "#000000"], [{ ...was, bg: "#010203", accent: "#33aa55" }, "#010203"], [was, "#000000"]])
    await withDom(server, { role: "admin", hash: "#/settings/appearance", handler: () => json({}, 404) }, async (d) => {
      const restore = stubPresetStyles(d);
      try { const p = await colors(d, { preset: "cobalt", trueBlack: false, custom }); assert.equal(p.shown().bg, page, JSON.stringify(custom)); assert.equal(p.shown().accent, custom.accent); } finally { restore(); }
    });
});
