'use strict';
// A GGUF that appears in the models folder becomes a usable model on its own: the server asks the
// model manager for files with no settings, registers each with safe defaults (8K context, the
// file's own chat template and sampling, MTP only when a head exists), and reloads the engine's
// presets once. Tuning and context measurement stay optional and separate.
//
// Deliberately conservative: a file the manager refuses (a draft head, a name already taken, a
// clash) is remembered and never retried, so a broken file cannot cause an endless retry loop.
// Admin-held models live in a separate `held` list (and loader-side models.held.ini / operator
// removals): their files stay untouched on disk, folder sync skips them on every tick without
// poisoning the permanent never-retry list, and unholding lets them register again (#3506).
// Registration never unloads a running model; when the engine is busy the new preset is picked up
// at the next reload.
const fs = require('node:fs');

const RETRY_NEVER = new Set([400, 409, 404]);

function isValidStem(value) {
  if (typeof value !== 'string') return false;
  if (!value || value.length > 255 || value.trim() !== value) return false;
  if (value === '.' || value === '..') return false;
  // eslint-disable-next-line no-control-regex
  if (/[\x00-\x1f\x7f/\\]/.test(value)) return false;
  return true;
}

function isHeldRefusal(e) {
  if (e?.status !== 409) return false;
  if (e?.held === true || e?.code === 'held' || e?.code === 'operator_removed') return true;
  return typeof e?.message === 'string' && /models\.held\.ini/i.test(e.message);
}

function createFolderSync({ listUnregistered, register, reloadPresets, writePresets = null, busy = () => false, stateFile = null, log = () => {},
  intervalMs = 15 * 60 * 1000, firstDelayMs = 20000, now = () => Date.now(), setTimer = setTimeout, clearTimer = clearTimeout }) {
  let timer = null, running = false, stopped = false, writeSeq = 0;
  let skip = new Set();
  let held = new Set();
  let lastWarnKey = null;
  const isBusy = async () => { try { return !!(await busy()); } catch { return true; } };
  const warnOnce = (key, message) => {
    if (lastWarnKey === key) return;
    lastWarnKey = key;
    log(message);
  };

  const loadState = () => {
    if (!stateFile) return;
    let rawText;
    try {
      rawText = fs.readFileSync(stateFile, 'utf8');
    } catch (e) {
      if (e?.code === 'ENOENT') return;
      warnOnce(`read:${e?.code || e?.message}`, `[models] could not read folder sync state (${e?.message || e}); keeping previous held/skip lists`);
      return;
    }
    let parsed;
    try {
      parsed = JSON.parse(rawText);
    } catch (e) {
      warnOnce(`parse:${e?.message}`, `[models] could not parse folder sync state (${e?.message || e}); keeping previous held/skip lists`);
      return;
    }
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
      warnOnce('root:not-object', '[models] invalid folder sync state root (expected JSON object); keeping previous held/skip lists');
      return;
    }
    let nextSkip = skip;
    let badSkip = 0;
    if (parsed.skip === undefined) {
      nextSkip = new Set();
    } else if (Array.isArray(parsed.skip)) {
      nextSkip = new Set();
      for (const entry of parsed.skip) {
        if (typeof entry === 'string' && entry.length > 0) nextSkip.add(entry);
        else badSkip++;
      }
    } else {
      warnOnce('skip:not-array', '[models] ignored invalid skip list in folder sync state (expected array)');
    }
    let nextHeld = held;
    let badHeld = 0;
    if (parsed.held === undefined) {
      nextHeld = new Set();
    } else if (Array.isArray(parsed.held)) {
      nextHeld = new Set();
      for (const entry of parsed.held) {
        if (isValidStem(entry)) nextHeld.add(entry);
        else badHeld++;
      }
    } else {
      warnOnce('held:not-array', '[models] ignored invalid held-model list in folder sync state (expected array); keeping previous held list');
    }
    skip = nextSkip;
    held = nextHeld;
    if (badHeld > 0) {
      warnOnce(`held:bad:${badHeld}`, `[models] ignored invalid held-model entr${badHeld === 1 ? 'y' : 'ies'} in folder sync state (${badHeld})`);
    } else if (badSkip > 0) {
      warnOnce(`skip:bad:${badSkip}`, `[models] ignored invalid skip entr${badSkip === 1 ? 'y' : 'ies'} in folder sync state (${badSkip})`);
    } else {
      lastWarnKey = null;
    }
  };

  const persist = () => {
    if (!stateFile) return;
    const payload = JSON.stringify({ skip: [...skip].slice(-500), held: [...held] });
    const tmp = `${stateFile}.tmp-${process.pid}-${++writeSeq}`;
    try {
      fs.writeFileSync(tmp, payload, { mode: 0o600 });
      fs.renameSync(tmp, stateFile);
    } catch {
      try { fs.unlinkSync(tmp); } catch { /* best effort */ }
    }
  };

  const remember = (stem) => {
    skip.add(stem);
    persist();
  };

  const hold = (stem) => {
    if (!isValidStem(stem)) return false;
    if (!held.has(stem)) {
      held.add(stem);
      persist();
      log(`[models] held ${stem}; folder sync will skip it without moving or deleting its file.`);
    }
    return true;
  };

  const unhold = (stem) => {
    if (!isValidStem(stem)) return false;
    if (!held.delete(stem)) return false;
    persist();
    log(`[models] unheld ${stem}; folder sync may register it on the next scan.`);
    return true;
  };

  loadState();

  async function run() {
    if (running) return { added: [], skipped: [...skip], held: [...held] };
    running = true;
    try {
      loadState();
      // #872: calibration and auto-tune restore models.ini by revision; a safe-defaults write
      // in the middle of one breaks that restore. Wait for the next tick instead.
      if (await isBusy()) return { added: [], held: [...held], deferred: true, at: now() };
      const stems = await listUnregistered();
      // A stem listed twice is set up once: the second register would get 409 and put it on the never-retry list.
      const unique = [...new Set(stems || [])];
      const fresh = unique.filter((s) => !held.has(s) && !skip.has(s));
      const added = [], failed = [], heldByLoader = [];
      let deferred = false;
      const registerFresh = async () => {
        for (const stem of fresh) {
          if (held.has(stem)) continue;
          // A held batch excludes new chat/tune admissions itself. Without it keep the old
          // per-file check, so a tune starting during the scan stops remaining writes.
          if (!writePresets && await isBusy()) { deferred = true; break; }
          try { await register(stem); added.push(stem); }
          catch (e) {
            if (isHeldRefusal(e)) { heldByLoader.push(stem); continue; }
            if (RETRY_NEVER.has(e?.status)) { remember(stem); continue; }
            failed.push(`${stem} (${e?.message || 'error'})`);
          }
        }
        return added;
      };
      let reload = null;
      if (fresh.length && writePresets) {
        try { reload = (await writePresets(registerFresh, (written) => written.length > 0)).reload; }
        catch (e) {
          // Busy is transient: never put these files in the permanent refusal list.
          if (e?.holdRefused) return { added: [], skipped: [...skip], held: [...held], deferred: true, at: now() };
          throw e;
        }
      } else {
        await registerFresh();
        if (added.length) { try { reload = await reloadPresets(); } catch { /* pending */ } }
      }
      if (added.length) {
        const note = reload?.ok ? '' : ' The engine will offer them after its next reload.';
        log(`[models] set up ${added.length} new model${added.length === 1 ? '' : 's'} from the models folder: ${added.join(', ')}.${note}`);
      }
      if (heldByLoader.length) log(`[models] kept ${heldByLoader.length} held model${heldByLoader.length === 1 ? '' : 's'} out of registration: ${heldByLoader.join(', ')}`);
      if (failed.length) log(`[models] could not set up: ${failed.join(', ')}`);
      const heldOut = [...new Set([...held, ...heldByLoader])];
      return { added, skipped: [...skip], held: heldOut, failed, ...(deferred ? { deferred } : {}), at: now() };
    } catch (e) {
      log(`[models] folder scan failed: ${e?.message || e}`);
      return { added: [], held: [...held], error: String(e?.message || e) };
    } finally { running = false; }
  }

  function start() {
    if (timer) return;
    stopped = false;
    // A stop() that lands while a scan runs must not be undone by the tick re-arming itself.
    const tick = async () => { await run().catch(() => {}); if (stopped) return; timer = setTimer(tick, intervalMs); if (timer.unref) timer.unref(); };
    timer = setTimer(tick, firstDelayMs);
    if (timer.unref) timer.unref();
  }
  function stop() { stopped = true; if (timer) clearTimer(timer); timer = null; }
  return { run, start, stop, skipped: () => [...skip], held: () => [...held], hold, unhold };
}

module.exports = { createFolderSync, isValidStem, isHeldRefusal };
