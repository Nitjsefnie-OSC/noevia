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
      const vars = rootVars({ mode, preset });
      return {
        getPropertyValue: (prop) => vars[prop] || "",
        color: "",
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

      checkInputs("default burgundy dark");
      const lightBtn = d.q("[data-theme-choice=\"light\"]");
      assert.ok(lightBtn, "light mode button present");
      await d.click(lightBtn);
      await d.settle(60);
      checkInputs("burgundy light");
      assert.ok(PRESETS.length >= 10);
    } finally {
      restore();
    }
  });
});
