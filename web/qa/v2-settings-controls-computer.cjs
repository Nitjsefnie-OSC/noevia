#!/usr/bin/env node
// Every control of Settings > Appearance, Layout and Mods is pressed on a computer, and the pages are compared before and after: one PASS line for each. The code, and what it needs, is in
// v2-settings-visible.cjs, which measures Transparency and True black by itself.
//   npm run build && node qa/v2-settings-controls-computer.cjs
'use strict';
process.env.QA_PART = 'controls'; process.env.QA_SIZE = 'computer';
require('./v2-settings-visible.cjs');
