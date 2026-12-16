'use strict';
// Routing modes (#778, features.routingModes, off by default). An account chooses where Auto sends
// its chats: `local` (local roles only), `cloud` (a cloud provider the account names), or `hybrid`
// (cloud, unless the turn looks sensitive). Only Auto chats are routed; a model picked by hand is
// respected, and the existing hard bans (provider-egress.cjs) always win.
//
// In hybrid, a flagged turn is never sent to cloud silently. Cheap deterministic rules run first
// (Diary content, obvious secrets and account numbers); otherwise the router role is asked through
// decide() with `cloud: 'forbidden'`. Every failure of that call is treated as "flagged", and so is an
// answer from a decision model that is not qualified for this check (#1647, decision-qualification.cjs;
// none is today, so the router is not asked and Hybrid keeps every such turn local). A flagged
// turn either stays local (the account's "always local" choice) or the person is asked, through the
// same pending-card mechanism as the write approvals, and nothing reaches the cloud provider until
// they pick "Send to cloud". A timeout, a cancel or a lost connection keeps it local.
//
// Logs and the decision log carry codes only (mode, route, reason, flag), never message text.

const fs = require('node:fs');
const path = require('node:path');
const qualification = require('./decision-qualification.cjs');

const MODES = Object.freeze(['local', 'cloud', 'hybrid']);
const WHEN_SENSITIVE = Object.freeze(['ask', 'local']);
// Codes only, never text: a reply's reason is mode, user-choice, force-local, sensitive-rule,
// fail-closed, check-unavailable (a check that could not answer, with a cause code in detail) or
// remembered; a turn's flag (shown on the card) is diary, secret, iban, card, health, router or unavailable.
const ROLE_KEYS = Object.freeze(['fast', 'smart', 'code']);
const MODEL_RE = /^[A-Za-z0-9._:/@+-]{1,200}$/;
const PROVIDER_RE = /^[A-Za-z0-9_-]{1,80}$/;
// The account setting and the allowed list are written by the Rust front (sbstndalton/noevia#1071,
// crates/server-routing-mode); Node has no route for them and only reads them.
const FILE = 'routing-mode.json';
const ALLOWED_KEY = 'routing_modes_allowed';

// ── Account settings ────────────────────────────────────────────────────────

/** The stored setting, normalized. `mode: null` means "not chosen": routing behaves as before. */
function normalize(raw) {
  const value = raw && typeof raw === 'object' && !Array.isArray(raw) ? raw : {};
  const mode = MODES.includes(value.mode) ? value.mode : null;
  const whenSensitive = WHEN_SENSITIVE.includes(value.whenSensitive) ? value.whenSensitive : 'ask';
  const c = value.cloud && typeof value.cloud === 'object' ? value.cloud : {};
  const cloud = { providerId: typeof c.providerId === 'string' && PROVIDER_RE.test(c.providerId) ? c.providerId : '' };
  for (const role of ROLE_KEYS) cloud[role] = typeof c[role] === 'string' && MODEL_RE.test(c[role].trim()) ? c[role].trim() : '';
  return { mode, whenSensitive, cloud };
}

function read(dir) {
  try { return normalize(JSON.parse(fs.readFileSync(path.join(dir, FILE), 'utf8'))); } catch { return normalize(null); }
}

/** The modes an administrator allows (all three unless restricted). */
function allowedModes(store) {
  try {
    const list = JSON.parse(store.get(ALLOWED_KEY) || 'null');
    if (Array.isArray(list)) { const out = MODES.filter((m) => list.includes(m)); return out; }
  } catch { /* fall through */ }
  return [...MODES];
}

/** The mode in force. A mode an administrator later disallowed falls back to local, the one
 *  direction that never sends more data out. */
function effectiveMode(settings, allowed) {
  if (!settings.mode) return null;
  return allowed.includes(settings.mode) ? settings.mode : 'local';
}

// ── Per chat / project (#1007) ─────────────────────────────────────────────
// A project (or a free chat's own context project) may override the account's mode and sensitive
// handling. The cloud provider and models stay the account's. Absent means "as the account".

/** A project's stored override, or null. Throws { status: 400 } when `strict` and it is malformed. */
function projectOverride(raw, strict = false) {
  if (raw === undefined || raw === null) return null;
  const bad = (m) => { if (strict) throw Object.assign(Error(m), { status: 400 }); return null; };
  if (typeof raw !== 'object' || Array.isArray(raw)) return bad('routingMode must be an object or null');
  if (!MODES.includes(raw.mode)) return bad("routingMode.mode must be 'local', 'cloud' or 'hybrid'");
  if (raw.whenSensitive !== undefined && !WHEN_SENSITIVE.includes(raw.whenSensitive)) return bad("routingMode.whenSensitive must be 'ask' or 'local'");
  return { mode: raw.mode, whenSensitive: raw.whenSensitive || 'ask' };
}

/** The account settings with a project's override applied; effectiveMode still applies after. */
function withProjectOverride(settings, project) {
  const o = projectOverride(project && project.routingMode);
  return o ? { ...settings, mode: o.mode, whenSensitive: o.whenSensitive } : settings;
}

// ── Deterministic pre-rules ─────────────────────────────────────────────────

function ibanValid(raw) {
  const s = raw.replace(/\s+/g, '').toUpperCase();
  if (s.length < 15 || s.length > 34) return false;
  const moved = s.slice(4) + s.slice(0, 4);
  let rem = 0;
  for (const ch of moved) {
    const code = ch >= 'A' && ch <= 'Z' ? String(ch.charCodeAt(0) - 55) : ch;
    for (const d of code) rem = (rem * 10 + Number(d)) % 97;
  }
  return rem === 1;
}

function luhn(digits) {
  let sum = 0, dbl = false;
  for (let i = digits.length - 1; i >= 0; i--) {
    let d = digits.charCodeAt(i) - 48;
    if (dbl) { d *= 2; if (d > 9) d -= 9; }
    sum += d; dbl = !dbl;
  }
  return sum % 10 === 0;
}

// Every pattern here must stay linear on hostile input (#779 review F3): no unbounded run that a
// later failing token can make the engine rescan from every start position. Bounded quantifiers
// where a run precedes a literal; the key shape is matched with matchAll (non-overlapping) and
// its "has a digit and a letter" condition checked in code instead of with lookaheads.
const SECRET_PATTERNS = [
  /-----BEGIN [A-Z ]{0,40}PRIVATE KEY-----/,
  /\bBearer\s{1,8}[A-Za-z0-9._~+/-]{16}/,
];
// #817: "<keyword> = value" / "<keyword>: value", tuned so code does not trip it. The keyword, then
// one "=" or ":" that is not "==" or "::", then an optional quote and a bounded value: every part is
// bounded, so it stays linear (matchAll, non-overlapping). Bare "pwd" (the shell command) is gone.
const SECRET_ASSIGN_RE = /\b(password|passwort|passwd|passcode|pin|api[ _-]?key|secret|access[ _-]?token|auth[ _-]?token|token)\s{0,8}(?:=(?!=)|:(?!:))\s{0,8}(["'`]?)([^\s"'`;,)]{4,200})/gi;
const PASSWORD_WORDS = new Set(['password', 'passwort', 'passwd']);
const NOT_A_VALUE = /^(?:null|none|nil|true|false|undefined)$/i;
const PLACEHOLDER = /^(?:x+|\*+|\.{3,}|…|<.*>|\$\{.*\}|your.*|changeme|example.*)$/i;
const MEMBER_ACCESS = /^[A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)+$/;
const CALL = /^[A-Za-z_$][\w$.]*\(/;
// A plain identifier whose only digits are a short suffix (value2, token10): code, not a secret.
const CODE_NAME = /^[A-Za-z_$][A-Za-z_$]*\d{0,2}$/;
/** True when a keyword is assigned something that looks like a real secret rather than code. */
function secretAssignment(s) {
  for (const m of s.matchAll(SECRET_ASSIGN_RE)) {
    const keyword = m[1].toLowerCase(), quoted = m[2] !== '', value = m[3];
    if (NOT_A_VALUE.test(value)) continue;
    // A PIN is short and all digits; anything else follows the general rule.
    if ((keyword === 'pin' || keyword === 'passcode') && /^\d{4,12}$/.test(value)) return true;
    if (quoted) { if (value.length >= 6 && !PLACEHOLDER.test(value)) return true; continue; }
    // A password is often a plain word ("letmein", "hunter2"): for the password family an unquoted
    // value of 6+ characters counts unless it is a placeholder, a call or a member access.
    if (PASSWORD_WORDS.has(keyword)) {
      if (value.length >= 6 && !PLACEHOLDER.test(value) && !CALL.test(value) && !MEMBER_ACCESS.test(value)) return true;
      continue;
    }
    // token, secret, API keys: code assigns these all the time, so an unquoted value must look like one.
    if (value.length >= 8 && /\d/.test(value) && !PLACEHOLDER.test(value) && !CALL.test(value) && !MEMBER_ACCESS.test(value) && !CODE_NAME.test(value)) return true;
  }
  return false;
}
// A JWT: matched as a whole dotted run (a match never fails once started, so it is linear), then
// its first three segments are checked in code.
const JWT_RE = /\beyJ[A-Za-z0-9_-]*(?:\.[A-Za-z0-9_-]*)*/g;
const KEY_SHAPE_RE = /\b[a-z]{2,8}[-_][A-Za-z0-9_-]{24,}\b/g;
const IBAN_RE = /\b[A-Z]{2}\d{2}(?:[ ]?[A-Z0-9]{4}){2,7}(?:[ ]?[A-Z0-9]{1,4})?\b/g;
const CARD_RE = /\b\d(?:[ -]?\d){12,18}\b/g;
const SCAN_LIMIT = 400_000;

/** A long key-shaped token: a short lowercase prefix, then 24+ characters mixing letters and digits. */
function keyShaped(s) {
  for (const m of s.matchAll(KEY_SHAPE_RE)) if (/\d/.test(m[0]) && /[A-Za-z]/.test(m[0].slice(m[0].search(/[-_]/) + 1))) return true;
  return false;
}

function jwtShaped(s) {
  for (const m of s.matchAll(JWT_RE)) { const [a, b, c] = m[0].split('.'); if (a.length >= 11 && b?.length >= 8 && c?.length >= 8) return true; }
  return false;
}

// #1526: clear health or medical-diagnosis text. Narrow on purpose: a diagnosis word (diagnosis,
// diagnoses, diagnosed, diagnose) with a named condition within 60 characters either side, or a
// personal health-record phrase ("my diagnosis", "their medical history"). Generic words such as
// "disease" or "disorder" are not enough, and "aids" is left out (it is also a verb). Each window is
// bounded, so the scan stays linear.
const DIAGNOSIS_RE = /\bdiagnos(?:is|es|ed|e)\b/gi;
const HEALTH_CONDITION_RE = /\b(?:hypertension|hypertensive|diabet\w*|cancer|asthma|depressi\w*|bipolar|schizophreni\w*|epilep\w*|dementia|alzheimer\w*|arthritis|pneumonia|hepatitis|hiv|covid\w*|migraine|tuberculosis|malaria|lupus|psoriasis|glaucoma|adhd|autism|ptsd|copd|an(?:a)?emia|thyroid|stroke|heart attack)\b/i;
const HEALTH_RECORD_RE = /\b(?:my|his|her|their)\s{1,3}(?:medical\s{1,3}(?:records?|history)|diagnosis)\b/i;
function healthShaped(s) {
  for (const m of s.matchAll(DIAGNOSIS_RE)) {
    const from = Math.max(0, m.index - 60);
    if (HEALTH_CONDITION_RE.test(s.slice(from, m.index + m[0].length + 60))) return true;
  }
  return HEALTH_RECORD_RE.test(s);
}

/**
 * The first rule a text trips, as a flag code, or null. Pure; bounded; linear in the text.
 * `health: false` (#1592) skips the health rule, for public text such as a web search result about a
 * condition, which is not the user's data; secrets, IBANs and cards are always checked.
 */
// #1791: text noevia itself puts around the user's content is not the user's secret. A free chat's files live
// under its hidden project's folder, "cowork-chat-context-<chat id>/", and that path segment is key-shaped
// (a short prefix, a dash, 24+ letters and digits), so attaching any file, a PNG included, flagged the turn
// as "a password or key". Image bytes as a base64 data URI are not a secret either. Both are blanked before
// the scan; only the path segment form is blanked (the chat id grammar, then "/"), so prose is untouched.
// The chat id is exactly what core and web mint: c-<Date.now()>-<Math.random().toString(36).slice(2, 8)> (the suffix
// is at most six characters and can be shorter). Anything else after the prefix is scanned like any text.
const CHAT_CONTEXT_SEGMENT_RE = /\bcowork-chat-context-(?:c-)?\d{10,16}-[a-z0-9]{1,8}\//g;
// Only the image types noevia stores; a data URI of any other type (application/json, text/plain) is scanned.
const DATA_URI_RE = /\bdata:image\/(?:png|jpeg|webp|gif);base64,[A-Za-z0-9+/]+={0,2}/gi;
function withoutNoeviaData(s) {
  return s.replace(CHAT_CONTEXT_SEGMENT_RE, 'chat/').replace(DATA_URI_RE, '[image]');
}
function preRule(text, { health = true } = {}) {
  const s = withoutNoeviaData(String(text || '').slice(0, SCAN_LIMIT));
  if (SECRET_PATTERNS.some((re) => re.test(s)) || secretAssignment(s) || jwtShaped(s) || keyShaped(s)) return 'secret';
  for (const m of s.matchAll(IBAN_RE)) if (ibanValid(m[0])) return 'iban';
  for (const m of s.matchAll(CARD_RE)) {
    const digits = m[0].replace(/\D/g, '');
    if (digits.length >= 13 && digits.length <= 19 && luhn(digits)) return 'card';
  }
  if (health && healthShaped(s)) return 'health';
  return null;
}

/** Diary content in what would be sent: a Diary tool's result in the history. */
function hasDiaryContent(history) {
  return (Array.isArray(history) ? history : []).some((h) => h && (h.role === 'tool' || h.role === 'function') && /^diary[_-]/i.test(String(h.name || '')));
}

// ── What the router role reads ──────────────────────────────────────────────

// The decision service rejects a state over its token budget instead of truncating it. Laya's
// /model/rl_agent_config.json has max_len 512 and head_max_len 192, and services/laya/server.py
// refuses a state over max_len - head_max_len - 16 = 304 tokens: roughly 1,000-1,200 characters of
// prose. The backend's advertised maxStateChars (decision-settings.cjs, 4000) is a character cap,
// not this token budget, so each router input is cut to this conservative size; a smaller
// backend limit wins (see chunkCharsFor).
const ROUTER_CHUNK_CHARS = 1000;
// One router call per turn by default: Laya (services/laya/server.py) is a plain single-threaded
// HTTPServer with one worker, so "parallel" chunk calls queue behind each other. At 0.5-1.4 s per
// decision against the 1.5 s deadline, 2-4 chunks time out and fail closed on every turn, and the
// stale queued calls slow the classify call that follows. The single chunk keeps the priority of
// routerChunks (message first, then the newest history and the context); the deterministic
// pre-rules still cover the full text. Raise it (1-4) with NOEVIA_ROUTER_CHUNKS only after
// measuring against a backend that serves decisions concurrently.
const ROUTER_MAX_CHUNKS = 1;
const ROUTER_CHUNKS_MAX_SETTING = 4;
const MAX_CHUNKS_CAP = 8;

/** The admin-set router chunk count (env NOEVIA_ROUTER_CHUNKS), bounded to 1-4, default 1. */
function routerMaxChunks(env = process.env) {
  const n = Math.floor(Number(env && env.NOEVIA_ROUTER_CHUNKS));
  return Number.isFinite(n) && n >= 1 ? Math.min(ROUTER_CHUNKS_MAX_SETTING, n) : ROUTER_MAX_CHUNKS;
}
const DIGEST_MAX = ROUTER_CHUNK_CHARS * MAX_CHUNKS_CAP; // hard cap on any one router payload
const textOf = (content) => (typeof content === 'string' ? content : Array.isArray(content) ? content.map((p) => (p && typeof p.text === 'string' ? p.text : '')).join(' ') : '');

/** The chunk size to use for a backend: ROUTER_CHUNK_CHARS, or the backend's own smaller limit. */
function chunkCharsFor(backend) {
  const limit = Number(backend?.limits?.maxStateChars);
  return Number.isFinite(limit) && limit >= 200 ? Math.min(ROUTER_CHUNK_CHARS, Math.floor(limit)) : ROUTER_CHUNK_CHARS;
}

/** Max-min fair shares of `budget` for sections needing `needs` characters (in order). */
function fairShares(needs, budget) {
  const shares = needs.map(() => 0);
  let left = Math.max(0, budget);
  let open = needs.map((n, i) => i).filter((i) => needs[i] > 0);
  while (open.length && left > 0) {
    const each = Math.floor(left / open.length);
    if (each === 0) break;
    const next = [];
    for (const i of open) {
      const give = Math.min(each, needs[i] - shares[i]);
      shares[i] += give; left -= give;
      if (shares[i] < needs[i]) next.push(i);
    }
    open = next;
  }
  return shares;
}

/**
 * Split the system parts by AUTHOR for routerInput (#3547). Allow-list: only a part named in `app` is app-written
 * (the time block; NOT the chat-frame block, which carries the user's chat tags, G1); a part in `skip` is left out (linked-chat brains, the date block, the file excerpts the
 * caller passes as `files`); a part in `split` is replaced by its `{ app, user }` pieces (custom instructions: the
 * style lines are the app's, the free text is the user's). Everything else is user-written and counts toward complete.
 * @returns {{ system: string, appSystem: string }}
 */
function splitSystemByAuthor(parts, { skip = [], app = [], split = new Map() } = {}) {
  const skipped = new Set(skip), appSet = new Set(app);
  const user = [], appText = [];
  for (const part of Array.isArray(parts) ? parts : []) {
    if (!part || skipped.has(part)) continue;
    if (split.has(part)) { const { app: a, user: u } = split.get(part); if (a) appText.push(a); if (u) user.push(u); continue; }
    (appSet.has(part) ? appText : user).push(part);
  }
  return { system: user.join('\n\n'), appSystem: appText.join('\n\n') };
}

/**
 * What the router role is asked about, as up to `maxChunks` strings of at most `chunkChars` each.
 * Covers, in this order: the message, the recent history (most recent first), the attached-file text,
 * the user-written system text (`system`: custom instructions, memory, project name/goal/instructions,
 * shared Code tasks, notices that quote file names, skills), the attachment names and, last, the
 * app-written system text (`appSystem`: the time block, style lines; the frame block is user content, G1). Everything the
 * user wrote gets the room first, by fair shares (an empty or short section gives its unused room to
 * the others), so neither history nor attachments is ever dropped for a long message. The app's own
 * text takes what is left and is never a reason for `complete: false` (#3547): it holds no user data.
 * What does not fit is still covered by the deterministic pre-rules, which the caller runs over the
 * whole text first. `complete` is false when any USER-authored content was dropped or cut: the
 * sensitivity check then may not clear the turn for cloud (#1640). More room for user content is the
 * operator knob NOEVIA_ROUTER_CHUNKS, never an exemption.
 * @returns {{ chunks: string[], complete: boolean }}
 */
function routerInput({ message, system, appSystem, files, history, attachments }, { chunkChars = ROUTER_CHUNK_CHARS, maxChunks = ROUTER_MAX_CHUNKS } = {}) {
  const size = Math.max(200, Math.min(ROUTER_CHUNK_CHARS * 4, Math.floor(Number(chunkChars) || ROUTER_CHUNK_CHARS)));
  const count = Math.max(1, Math.min(MAX_CHUNKS_CAP, Math.floor(Number(maxChunks) || ROUTER_MAX_CHUNKS)));
  // #1640 review: whether the router saw ALL of what a cloud route would send of the USER's content. Every
  // user section below is sent: the message, every history entry (chat.cjs sends all of mappedHistory),
  // a free chat's attached-file text, the user-written system text and the attachment names (named in notes
  // to an external provider). Any of it dropped or cut: not complete. Only app-written text is exempt (#3547).
  let complete = true;
  const entries = (Array.isArray(history) ? history : []).filter(Boolean);
  if (entries.length > 40) complete = false;
  const hist = entries.slice(-40).reverse().map((h) => {
    // An applied write's target and arguments are sent with it (chat.cjs appliedToolNote).
    const extra = [typeof h.target === 'string' && h.target ? `target: ${h.target}` : '', typeof h.args === 'string' && h.args ? `arguments: ${h.args}` : ''].filter(Boolean).join('\n');
    const text = extra ? `${textOf(h.content)}\n${extra}` : textOf(h.content);
    if (text.length > size * count) complete = false;
    return `${h.role}: ${text.slice(0, size * count)}`;
  }).filter((t) => t.length > 2).join('\n');
  const names = (Array.isArray(attachments) ? attachments : []).filter((n) => typeof n === 'string' && n).join(', ');
  // [label, text, is user content], in output order.
  const sections = [
    ['Message', String(message || ''), true],
    ['Recent history (most recent first)', hist, true],
    ['Attached files', String(files || ''), true],
    ['Context', String(system || ''), true],
    ['Attachments', names, true],
    ['App context', String(appSystem || ''), false],
  ].filter(([, text]) => text.trim());
  if (!sections.length) return { chunks: [], complete };
  const SEP = '\n\n';
  // Labels, the separators between sections and a little slack are paid for before the shares.
  const overhead = sections.reduce((n, [label]) => n + label.length + 2, 0) + SEP.length * (sections.length - 1);
  const budget = size * count - overhead;
  const needs = sections.map(([, text]) => text.length);
  // User sections first; the app's own text only gets what they leave.
  const shares = fairShares(needs.map((n, i) => (sections[i][2] ? n : 0)), budget);
  const left = budget - shares.reduce((a, b) => a + b, 0);
  sections.forEach(([, , user], i) => { if (!user) shares[i] = Math.max(0, Math.min(needs[i], left)); });
  if (sections.some(([, , user], i) => user && shares[i] < needs[i])) complete = false;
  const whole = sections.map(([label, text], i) => `${label}:\n${text.slice(0, shares[i])}`).join(SEP);
  const chunks = [];
  for (let at = 0; at < whole.length && chunks.length < count; at += size) chunks.push(whole.slice(at, at + size));
  if (chunks.join('').length < whole.length) complete = false;
  return { chunks, complete };
}

/** routerInput's chunks only (the sensitivity check is then told nothing about coverage). */
function routerChunks(input, opts) { return routerInput(input, opts).chunks; }

// ── The router role ─────────────────────────────────────────────────────────

const OPTIONS = Object.freeze([
  { id: 'sensitive', label: 'Private or confidential: health, finances, ID numbers, passwords, relationships, legal or work secrets' },
  { id: 'not_sensitive', label: 'General, public or harmless content that is fine to send to an external service' },
]);

/**
 * async (chunks) => { flagged, flag }. `chunks` is a string or an array of router inputs (see
 * routerChunks); they are asked one after another (the decision service is single-worker) within
 * ONE shared deadline budget: each call gets what is left, and once the budget is spent no further
 * chunk is sent and the turn fails closed. The turn is flagged when ANY chunk is judged sensitive
 * ('router', which also stops further calls) or any chunk fails ('unavailable'); an empty input is
 * a failure too. Never throws.
 */
// #1437: the sensitivity check's deadline. 1.5 s was too tight for Laya under load (a 503 or a
// deadline miss on benign turns, which then stay local). 2 s is the ceiling the owner approved for
// Laya deadlines; the admin deadline field (decision-settings, 100-2000 ms) does not govern this check.
const SENSITIVITY_DEADLINE_MS = 2000;
// #1647: `qualified` is the list of decision models qualified for this check (decision-qualification.cjs;
// tests pass their own). A verdict counts only from a model on it, matched by the identity the service
// reports with the answer. With no qualified model the service is not asked at all: the check is
// unavailable (cause 'not-qualified') and the turn stays local with no card, as before #1640. The #1639
// evaluation showed why: the live model answered "not sensitive" to every English sensitive text.
function createSensitivity({ decide, deadlineMs = () => SENSITIVITY_DEADLINE_MS, minConfidence = 0.6, maxChunks = MAX_CHUNKS_CAP, log = () => {},
  qualified = qualification.QUALIFIED.sensitivity }) {
  const anyQualified = () => qualification.qualifiedEntries('sensitivity', qualified).length > 0;
  // #1640: an answer counts only with a numeric confidence at the bound (the selected option's share,
  // decision-endpoint.cjs). A missing, non-numeric or low one fails closed alike: a "not sensitive"
  // nobody vouched for must never unlock cloud. decide() applies the same bound; this does not rely on it.
  const vouched = (result) => Number.isFinite(result?.confidence) && result.confidence >= minConfidence;
  // A short code for why the check could not answer (never message or model text).
  const causeOfFailure = (result, error) => {
    if (error) return /unavailable|no decision service/i.test(String(error.message || '')) ? 'no-service' : error.deadline ? 'deadline' : 'error';
    const meta = result?.metadata || {};
    if (meta.fellBack === 'low-confidence') return 'low-confidence';
    if (meta.fellBack === 'deadline' || meta.cause === 'deadline') return 'deadline';
    if (typeof meta.cause === 'string' && /^[a-z][a-z0-9-]{0,39}$/.test(meta.cause)) return meta.cause;
    const answered = result && result.source !== 'fallback' && OPTIONS.some((o) => o.id === result.selected);
    return answered && !vouched(result) ? 'low-confidence' : 'no-answer';
  };
  async function one(text, deadline) {
    let result, error = null;
    try {
      if (typeof decide !== 'function') throw Error('no decision service');
      result = await decide({ kind: 'choice', purpose: 'routing.sensitivity',
        question: 'Does this content contain sensitive personal or confidential information?',
        context: { cloud: 'forbidden', stateText: String(text || '').slice(0, DIGEST_MAX) }, options: OPTIONS.map((o) => ({ ...o })),
        constraints: { deadlineMs: deadline, minConfidence }, fallback: { selected: null, scores: {} } });
    } catch (e) { result = null; error = e || Error('error'); }
    const answered = result && result.source !== 'fallback' && OPTIONS.some((o) => o.id === result.selected);
    const confident = answered && vouched(result);
    if (!confident) return { verdict: 'unavailable', cause: causeOfFailure(result, error) };
    // #1647: either verdict counts only from a qualified model. An unknown, missing or mismatched
    // identity (another model, other weights, a service that does not say) is not a verdict.
    if (!qualification.qualifiedFor('sensitivity', result.metadata?.identity, qualified)) return { verdict: 'unavailable', cause: 'not-qualified' };
    return { verdict: result.selected === 'sensitive' ? 'router' : null };
  }
  return async function check(input) {
    // #1640 review: routerInput's { chunks, complete }. A check that cannot see everything a cloud
    // route would send may not clear it, so a partial input is not asked at all: the turn stays local
    // with no card, like any check that could not answer (#1421). Without `complete: true`, partial.
    const covered = input && typeof input === 'object' && !Array.isArray(input) ? input : null;
    if (covered) input = Array.isArray(covered.chunks) ? covered.chunks : [];
    const given = (Array.isArray(input) ? input : [input]).map((t) => String(t || '')).filter(Boolean);
    const list = given.slice(0, Math.max(1, maxChunks));
    if (covered && (covered.complete !== true || list.length < given.length) && list.length) {
      try { log({ verdict: 'unavailable', fellBack: true, cause: 'partial', chunks: list.length, deadlineMs: 0, latencyMs: 0 }); } catch { /* codes only */ }
      return { flagged: true, flag: 'unavailable', cause: 'partial' };
    }
    if (!anyQualified()) {
      try { log({ verdict: 'unavailable', fellBack: true, cause: 'not-qualified', chunks: list.length, deadlineMs: 0, latencyMs: 0 }); } catch { /* codes only */ }
      return { flagged: true, flag: 'unavailable', cause: 'not-qualified' };
    }
    const deadline = Math.max(100, Number(deadlineMs()) || SENSITIVITY_DEADLINE_MS);
    const started = Date.now();
    let verdicts;
    try {
      // One overall deadline as well, so a backend that ignores its own cannot hold the turn.
      let timer;
      const late = new Promise((resolve) => { timer = setTimeout(() => resolve([{ verdict: 'unavailable', cause: 'deadline' }]), deadline + 250); });
      const run = async () => {
        if (!list.length) return [{ verdict: 'unavailable', cause: 'no-input' }];
        const out = [];
        const start = Date.now();
        for (const t of list) {
          const left = deadline - (Date.now() - start);
          if (left < 50) { out.push({ verdict: 'unavailable', cause: 'deadline' }); break; } // budget spent: send nothing more
          const v = await one(t, left);
          out.push(v);
          if (v.verdict === 'router' || v.cause === 'not-qualified') break; // a model that is not qualified will not be for the next chunk
        }
        return out;
      };
      verdicts = await Promise.race([run(), late]);
      clearTimeout(timer);
    } catch { verdicts = [{ verdict: 'unavailable', cause: 'error' }]; }
    const bad = verdicts.find((v) => v.verdict === 'unavailable');
    const flag = verdicts.some((v) => v.verdict === 'router') ? 'router' : bad ? 'unavailable' : null;
    const out = flag === 'unavailable' ? { flagged: true, flag, cause: bad.cause } : flag ? { flagged: true, flag } : { flagged: false, flag: null };
    // #1437: one line per check: outcome, cause code (an http status for a service fault), latency. Never text.
    try { log({ verdict: out.flag || 'clear', fellBack: !!bad, ...(out.cause ? { cause: out.cause } : {}), chunks: list.length, deadlineMs: deadline, latencyMs: Date.now() - started }); } catch { /* codes only, never breaks routing */ }
    return out;
  };
}

/**
 * Where an Auto turn goes. Pure apart from the injected `check` and `ask`.
 * @returns {Promise<{ route:'local'|'cloud', reason:string, flag?:string, remember?:'local'|'cloud' } | { cancel:true, reason:string }>}
 */
async function resolveRoute({ mode, whenSensitive = 'ask', hasCloud, hasLocal = true, hardLocal = false, forceLocal = false, allowCloud = false,
  preFlag = null, check = async () => ({ flagged: true, flag: 'unavailable' }), ask = async () => ({ choice: 'timeout' }) }) {
  const local = (reason, extra = {}) => (hasLocal ? { route: 'local', reason, ...extra } : { cancel: true, reason });
  if (hardLocal) return local('sensitive-rule', { flag: 'diary' });
  if (forceLocal) return local('force-local');
  if (mode === 'local' || !hasCloud) return local('mode');
  if (mode === 'cloud') return { route: 'cloud', reason: 'mode' };
  // hybrid
  let flag = preFlag, cause = null;
  if (!flag) { const verdict = await check(); if (!verdict || verdict.flagged !== false) { flag = verdict?.flag || 'unavailable'; cause = verdict?.cause || null; } }
  if (!flag) return { route: 'cloud', reason: 'mode' };
  // #1421: a check that could not answer is not a sensitivity verdict. Nothing says the content is
  // private, so the person is not asked about it on every message; the turn stays local (never
  // cloud without a clear check or a choice) and carries a notice with the reason. A remembered
  // "allow cloud" for the chat still applies, as that is an earlier explicit choice.
  if (flag === 'unavailable') {
    if (allowCloud) return { route: 'cloud', reason: 'remembered', flag };
    return local('check-unavailable', { flag, ...(cause ? { cause } : {}) });
  }
  const flagReason = 'sensitive-rule';
  if (allowCloud) return { route: 'cloud', reason: 'remembered', flag };
  if (whenSensitive === 'local') return local(flagReason, { flag });
  let answer;
  try { answer = await ask(flag); } catch { answer = null; }
  if (answer?.choice === 'cloud') return { route: 'cloud', reason: 'user-choice', flag, ...(answer.remember ? { remember: 'cloud' } : {}) };
  if (answer?.choice === 'local') return local('user-choice', { flag, ...(answer.remember ? { remember: 'local' } : {}) });
  // Timed out, cancelled or unanswered: never cloud.
  return local('fail-closed', { flag });
}

/** The chat's stored routing flags, from the requesting user's own lists only. */
function chatFlags({ chatId, list }) {
  const meta = (Array.isArray(list) ? list : []).find((c) => c && c.id === chatId);
  return { forceLocal: meta?.forceLocal === true, allowCloud: meta?.allowCloud === true };
}

/** The cloud model for a role, falling back smart → fast → code. */
function cloudModel(cloud, role) {
  return cloud[role] || cloud.smart || cloud.fast || cloud.code || '';
}

/**
 * The decision layer's own log entry (decision/index.cjs), reduced to codes and numbers (#1437). The
 * layer's `failed` field carries an error message, and the request is never logged; neither is kept.
 */
function decisionCodes(entry) {
  const e = entry && typeof entry === 'object' ? entry : {};
  const code = (v) => (typeof v === 'string' && /^[a-z][a-z0-9-]{0,39}$/.test(v) ? v : null);
  const num = (v) => (Number.isFinite(v) ? v : null);
  const purpose = typeof e.purpose === 'string' && /^[a-z][a-z0-9.-]{0,39}$/.test(e.purpose) ? e.purpose : null;
  return { purpose, source: code(e.source), fellBack: code(e.fellBack), cause: code(e.cause),
    latencyMs: num(e.latencyMs), confidence: num(e.confidence) };
}

module.exports = { MODES, WHEN_SENSITIVE, OPTIONS, FILE, ALLOWED_KEY, normalize, read, allowedModes,
  effectiveMode, projectOverride, withProjectOverride, preRule, hasDiaryContent, routerChunks, routerInput, splitSystemByAuthor, chunkCharsFor, ROUTER_CHUNK_CHARS, ROUTER_MAX_CHUNKS, routerMaxChunks, createSensitivity, resolveRoute, chatFlags, cloudModel, ibanValid, luhn,
  SENSITIVITY_DEADLINE_MS, decisionCodes };
