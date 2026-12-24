#!/usr/bin/env node
// Draws a logo style's PNG files from its three SVG files (icon.svg, icon-maskable.svg, tab.svg). Dev only, needs Playwright and a Chrome.
//   node scripts/logo-pngs.cjs planet          PLAYWRIGHT_MODULE, QA_CHROME_PATH as for the scripts in qa/
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

const dir = path.join(__dirname, '..', 'public', 'v2-assets', 'logo', process.argv[2] || '');
const FILES = [['icon.svg', 180, 'icon-180.png'], ['icon.svg', 192, 'icon-192.png'], ['icon.svg', 512, 'icon-512.png'], ['icon-maskable.svg', 512, 'icon-maskable-512.png'], ['tab.svg', 32, 'tab-32.png']];

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.QA_CHROME_PATH || undefined });
  try {
    for (const [from, size, to] of FILES) {
      const page = await browser.newPage({ viewport: { width: size, height: size }, colorScheme: 'dark' });
      await page.setContent(`<style>body{margin:0;background:transparent}svg{display:block;width:${size}px;height:${size}px}</style>${fs.readFileSync(path.join(dir, from), 'utf8')}`);
      await page.screenshot({ path: path.join(dir, to), omitBackground: from === 'tab.svg' });
      await page.close();
    }
  } finally { await browser.close(); }
})();
