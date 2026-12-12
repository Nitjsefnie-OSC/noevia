'use strict';
// Per-request sampling overrides on POST /api/chat (issue #3797).
//
// Narrowly honours top-level `temperature` (0..=2), `top_k` (1..=200 integer),
// `top_p` (0..=1), and `seed` (u32 integer: 0..=4294967295) for that turn only.
// Precedence: request > project.sampling > auto preset / models.ini default.
// Strict validation: wrong types or out-of-range values return 400.
// Unknown sampling keys are dropped. Values are never persisted to the project.

const { PRESETS, sanitizeExplicitSampling } = require('./sampling-presets.cjs');

const INVALID_CODE = 'chat_sampling_invalid';
const REQUEST_SAMPLING_KEYS = Object.freeze(['temperature', 'top_p', 'top_k', 'seed']);
const SEED_MAX = 0xFFFFFFFF; // 4294967295 (u32::MAX)

const INVALID_MESSAGES = Object.freeze({
  temperature: 'Invalid temperature: expected a finite number between 0 and 2.',
  top_p: 'Invalid top_p: expected a finite number between 0 and 1.',
  top_k: 'Invalid top_k: expected an integer between 1 and 200.',
  seed: 'Invalid seed: expected an integer between 0 and 4294967295.',
});

const nullish = (v) => v === undefined || v === null;

/**
 * Strictly parses and validates per-request top-level sampling overrides from a
 * POST /api/chat request body. Unknown sampling keys are ignored (dropped).
 * @param {unknown} body
 * @returns {{ ok: true, overrides: Record<string, number>|null } | { ok: false, key: string, error: string }}
 */
function parse(body) {
  if (!body || typeof body !== 'object' || Array.isArray(body)) {
    return { ok: true, overrides: null };
  }
  const out = {};
  let any = false;

  if (!nullish(body.temperature)) {
    const v = body.temperature;
    if (typeof v !== 'number' || !Number.isFinite(v) || v < 0 || v > 2) {
      return { ok: false, key: 'temperature', error: INVALID_MESSAGES.temperature };
    }
    out.temperature = v === 0 ? 0 : v;
    any = true;
  }

  if (!nullish(body.top_p)) {
    const v = body.top_p;
    if (typeof v !== 'number' || !Number.isFinite(v) || v < 0 || v > 1) {
      return { ok: false, key: 'top_p', error: INVALID_MESSAGES.top_p };
    }
    out.top_p = v === 0 ? 0 : v;
    any = true;
  }

  if (!nullish(body.top_k)) {
    const v = body.top_k;
    if (typeof v !== 'number' || !Number.isInteger(v) || v < 1 || v > 200) {
      return { ok: false, key: 'top_k', error: INVALID_MESSAGES.top_k };
    }
    out.top_k = v;
    any = true;
  }

  if (!nullish(body.seed)) {
    const v = body.seed;
    if (typeof v !== 'number' || !Number.isInteger(v) || v < 0 || v > SEED_MAX) {
      return { ok: false, key: 'seed', error: INVALID_MESSAGES.seed };
    }
    out.seed = v === 0 ? 0 : v;
    any = true;
  }

  return { ok: true, overrides: any ? out : null };
}

/**
 * Merges validated per-request sampling overrides on top of the result of
 * `selectSamplingParams`. Request overrides win over project.sampling and auto presets.
 * Never mutates `base`, `overrides`, or `projectSampling`.
 */
function apply(base, overrides, projectSampling = null) {
  if (!overrides || typeof overrides !== 'object') return base;
  const keys = REQUEST_SAMPLING_KEYS.filter((k) => Object.prototype.hasOwnProperty.call(overrides, k));
  if (keys.length === 0) return base;

  const params = { ...(base && base.params ? base.params : {}) };
  for (const key of keys) {
    params[key] = overrides[key];
  }

  let source;
  if (!base || !base.presetId) {
    source = 'explicit';
  } else {
    const preset = PRESETS[base.presetId] || PRESETS.general;
    const projExplicit = sanitizeExplicitSampling(projectSampling) || {};
    const allExplicit = Object.keys(preset).every(
      (k) => Object.prototype.hasOwnProperty.call(projExplicit, k) || Object.prototype.hasOwnProperty.call(overrides, k),
    );
    source = allExplicit ? 'explicit' : 'auto';
  }

  return {
    ...(base || {}),
    params,
    source,
  };
}

const invalidAnswer = (error) => ({
  error: error || 'Invalid sampling parameter for this chat request.',
  code: INVALID_CODE,
});

module.exports = {
  INVALID_CODE,
  INVALID_MESSAGES,
  REQUEST_SAMPLING_KEYS,
  SEED_MAX,
  parse,
  apply,
  invalidAnswer,
};
