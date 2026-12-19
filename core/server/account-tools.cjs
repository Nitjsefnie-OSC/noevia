'use strict';
// L38 F8: the person's saved tool choices: `tools` in users/<id>/account-preferences.json, which the Rust front
// writes (GET/PUT /api/account/preferences, crates/server-account `ToolPrefs`) and chat.cjs reads here.
//   personal: personal toolbox ids (tools-mode.cjs isPersonalBox) switched on for every chat; they are off outside
//             the Diary by default.
//   off:      toolbox ids switched off (never offered; `core` cannot be). `web-search` here is the web opt-out.
// Read as the Rust side reads it: only well-formed ids, each once, at most MAX_IDS. A missing or damaged file is
// the default and never breaks a chat.
const fs = require('node:fs');
const path = require('node:path');

const FILE = 'account-preferences.json';
const MAX_IDS = 64;
const MAX_ID_CHARS = 64;
const ID_RE = /^[a-z0-9][a-z0-9_-]*$/;

function ids(list) {
  const out = [];
  if (!Array.isArray(list)) return out;
  for (const id of list) {
    if (typeof id === 'string' && id.length <= MAX_ID_CHARS && ID_RE.test(id) && !out.includes(id) && out.length < MAX_IDS) out.push(id);
  }
  return out;
}

function read(dir) {
  try {
    const t = JSON.parse(fs.readFileSync(path.join(dir, FILE), 'utf8'))?.tools;
    if (!t || typeof t !== 'object' || Array.isArray(t)) return { personal: [], off: [] };
    return { personal: ids(t.personal), off: ids(t.off) };
  } catch { return { personal: [], off: [] }; }
}

module.exports = { read, MAX_IDS };
