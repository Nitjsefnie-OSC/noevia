#!/usr/bin/env node
// Offline QA backend for UI v2 (src/v2): serves a v2 build and answers the API calls v2 makes with
// synthetic data, in memory, so sign-in, the chat list, streaming, Stop, Retry/Continue, Regenerate,
// Edit & re-run and Settings can be click-tested without a live server. Synthetic data only.
//   npm run build && node qa/v2-stub-server.cjs [port]   → http://127.0.0.1:<port>/ui-v2.html
//   QA_SETUP=1 starts as a brand-new server (the first-run wizard; setup code qa-setup-code); QA_ONBOARD=member|admin|both makes that account's start unfinished so the guided walk-through shows after sign-in.
//   QA_NATIVE=1 turns native-app sign-ins on (Settings > Devices lists two synthetic apps, revocable); QA_SHARING=off|lan|unavailable sets file sharing (default off: Connect a device turns it on); QA_FAIL_DEVICES=1 makes app-password and native-app writes answer 500.
//   QA_FRAMING=1 turns chat organising on (tags on two chats, a link between them, a suggested project and tags after a new chat's first message); QA_CONTEXT=<percent> sets how full the chat memory reads (default 38; Compact lowers it to 30); QA_SKILLS=1 gives the QA HomeLab project one reviewed skill to pin; QA_CODE=1 turns the code harness on (Task mode in the QA HomeLab project, a task that waits for permission); QA_ENGINE_VIEW=1 turns the `engineView` switch on (Engine > Live) and adds the synthetic data it reads: a varying reply speed, a flagged system model, a loaded model whose name only looks like a system one, and the service assignments; QA_ENGINE_VIEW=1 also serves GET /api/engine/devices in the shape the Backend plan gives (admin: full readings; member: the reduced answer), with QA_ENGINE_NODEVICES=1 answering 404 (the route is not there) and QA_ENGINE_DEVICES_FAIL=1 answering 500; QA_ENGINE_MACHINES_FAIL=1 makes the machines list (GET /api/models/machines) answer 500, so the Live section's "Machines list unavailable" path can be seen; QA_ENGINE_PLACEMENT=measured|estimated|wide|nolayers|off serves GET /api/engine/placement (administrators; a member gets 403) with a per-layer list for the layer strip (see the route); QA_ENGINE_DEVICES_STALE=1 freezing measuredAt at a time a minute before the stub started (a server whose readings stopped moving: the screen must say 'Stale reading'); otherwise measuredAt is the time of each read; QA_RELEASE=1 makes deleting Synthetic-Embed refuse 'in use' six times before it goes through (the wait-for-release state).
//   QA_CONNECT=drive|nextcloud sets how Settings > Integrations starts (drive: Drive connected with a backup copy switch; default: Drive not connected, Nextcloud sign-in needs repair); QA_CHATGPT=1 turns Sign in with ChatGPT on (device code QA-CHATGPT-1234, approved on the third check); QA_FAIL_CONNECT=1 makes every connection write answer 500; QA_BACKUP_SLOT=unclaimed|unreadable makes an administrator see the backup Drive as having no owner or as unreachable (flags only, no copy switch) until Claim backup is pressed.
//   QA_VERSION=<id> makes /version.json report that build (a page built with another STAMP_VERSION then reloads once, as a phone home-screen app does after a deploy); old addresses such as /c/<chat> answer with the page.
//   QA_SPACES=off|fail and QA_ASSISTANTS=off|fail: Spaces and Assistants are on by default (two Spaces with pages, one assistant); off makes /api/spaces or /api/specialists answer 404 like an older server (the rail entry is absent), fail makes them answer 500. POST /api/qa-spaces {externalEdit:{space,page,title?,content?}} edits a page as another tab would (its version moves on), {failNext:'save'|'save-409'} refuses the next page write, {deletePage:{space,page}} removes one.
//   QA_DIARY_TALK=1 opens the Diary as a conversation (diary-talk-play.cjs plays its server; old: the Diary service is too old for it); POST /api/qa-diary {talk:{next,days,records,slow,first}} says what happens next.
//   QA_STORAGE=down|slow|legacy|backup-failed sets the Diary's storage health (down: the status read and every Diary write answer 503; slow: the status read takes 3.5 s; legacy: the old Diary on the server's own disk, with the copy offer, 3 synthetic files; backup-failed: the backup line fails); POST /api/qa-diary {storage:'ok'|'down'|'slow'|'legacy'|'backup-failed'} changes it while the page is open.
//   Project tabs (D8 to D11, synthetic; state in memory, QA project 'QA HomeLab'): QA_RESEARCH=1|off|fail|unavailable (deepResearch switch on / off / the research routes answer 500 / research cannot start; a started job runs 9 s: three questions, then a saved report file; stopping it offers a partial report; QA_FAIL_RESEARCH=1 makes a start answer 500); QA_BROWSER=1|off|noproxy|down (browserExecutor on / off / no network proxy set up / proxy not answering; a started task asks to submit a form after 3 s, then finishes 3 s after the answer); QA_SKILLS=1 also serves the skills list (a skill to review, one on, one with scripts, one that needs fixing; QA_SKILLS_CONFLICT=1 makes the first switch answer 409 with a changed file); QA_CODE=1 turns the code harness on and QA_PIPELINE=1 also adds a planned, audited task with its accept card (plan, audit, evidence, reviewer findings, merge offered); the harness's own start also works (POST /api/projects/proj-qa1/code).
//   QA_SYNC=1 gives the QA project one linked folder (its sources/sync route counts calls: /api/qa-sync-count); QA_APPEARANCE=light|dark|system is the account's saved appearance (/api/profile/appearance); a message containing 'review-events' streams the routing, scope, remembered-route and first-word events.
//   QA_MANY_SESSIONS=1 makes Settings > Account list 307 synthetic signed-in devices with one flagged `current: true` (#231); QA_MANY_SESSIONS=noflag lists the same 307 with no `current` flag.
//   QA_NOMODEL=1 makes the server report no installed model (the chat home says why a first reply cannot start).
//   QA_INFERENCE_DOWN=1 starts GET /api/health with inferenceUp=false (QA-only stub control POST /api/qa-health {inferenceUp} toggles it while open; real server has no /api/qa-health route).
//   web#301 (noevia-rs#931): QA_DETACH=kept answers a chat turn sent with `x-noevia-detach: 1` with `x-noevia-detached: 1` and a `{"type":"detach","kept":true}`
//   event; the reply streams on after the page goes away and the server appends it after the turn's user message (the reply so far, marked interrupted, on
//   POST /api/chat/stop). QA_DETACH=notkept sends `kept:false`; off (the default, so other scripts keep today's turn) sends no event. Without kept the client
//   saves. POST /api/qa-detach {mode} switches it while running ({holdNextSaveMs} holds the next history save that long, web#340); GET /api/qa-detach lists the stops, the server's appends and every history save per chat.
//   noevia#4497: a Stop of a kept turn is answered once that save is done, for 4 s at most (`save`: saved, or pending). {stopSaveMs} holds the save that
//   long; {stopAnswer: 'old'} answers at once and without `save`, as servers before #4497 did.
//   A message containing 'longreply' streams a long reply slowly.
//   QA_GENUI=1 turns the `generativeUi` switch on (plan 2026-12-01-web-generative-ui-in-chat §4, backend plan §3): a message starting "/ui <kind>" (choices, questions, other, confirm,
//   form, table, chart, progress, keyvalue, six; diagram, bigflow and checklist too; explainer is experimental; bad is refused by the client) streams one `ui` event
//   {type, uiId: "ui_…", v: 1, spec, fallback, index} with a fallback the stub writes; "/ui <kind> untrusted" adds `untrusted: true` after a public read;
//   "/ui confirm-tool" also raises a write approval card and keeps the reply open until it is answered or stopped. A `uiAnswer` on /api/chat is
//   checked as Backend B6 plans it (unknown card or option → 400 uiAnswerInvalid, a second answer → 409 uiAnswerUsed) and the next answer can be
//   refused on demand: QA_GENUI_REFUSE=used|stale|invalid|forbidden refuses every answer, POST /api/qa-genui {refuseNext:'used'|'stale'|'invalid'|'forbidden'|'drop'}
//   refuses only the next one ('drop' closes the connection with no answer). GET /api/qa-genui reads the answers received. Without QA_GENUI the
//   switch is off: "/ui <kind>" still streams the event (the client shows the fallback text) and `uiAnswer` is ignored.
//   QA_PER_CHAT_MODEL=1 (#223) turns the perChatModel feature on: a free or project chat's saved record keeps `routing` ('auto'|'manual') and `model` (null clears), POST /api/chat takes the same two fields, answers with that model and says what it received in its reply text ('[routing=manual model=...]'). The QA project 'QA HomeLab' then runs on a manual model (Synthetic-27B), so a chat's own Auto (true Auto) can be told from the project's setting; a project chat keeps the two fields as a free chat does. Without it the server behaves as one that predates the feature: both fields are dropped from a saved chat and ignored in a request, and the project is on Auto.
//   Settings > Automatic roles: QA_ROLE_GONE=code,vision starts those roles on a model that is gone; QA_ROLE_MACHINE=smart starts them on a model another machine serves (a save naming it is refused 400); QA_FAILED_LOAD=1 adds an installed model whose last load failed (offered, saveable); QA_ROLE_SYSTEM=creative starts those roles on the system model (flagged `system`: installed, but not a chat model, so the row says so and a save clears it or blocks); POST /api/qa-roles {moveToMachine:{model,roles:['smart']}} moves a model to another machine while the page is open.
//   Chat and gone roles (#3505): QA_ROLE_FALLBACK=1 makes every reply say Smart's gone model was replaced (meta `fallbacks` and `routingDecision.fallbacks`; =bare sends only the meta list); QA_ROLES_STALE=1 makes every chat send answer the 409 `auto_roles_stale` with `missing` (=old: the English sentence only, no code).
//   QA_REFUSE_LONG=<chars> (#3603) refuses a chat message longer than that as the server does: an `error` event with code `message_too_long` and no reply text.
//   QA_ENGINE=http://127.0.0.1:18000/v1 QA_ENGINE_MODEL=<model> routes chat to a live llama.cpp engine (via ssh -L); QA_DIST=<dir> serves another build. Sign in as qa-v2 / qa-v2-password.
//   QA_AGENTS_MEMBERS=1 (with AGENTS_BACKEND=1 QA_AGENT_STATES=1) serves the synthetic agent states to members too, not only the administrator.
//   QA_HARNESSES=1 (UI PR4, plan 2026-12-03-9slot-autorouter §3) turns codeHarness on and serves GET /api/code/harnesses (neutral labels, one unavailable with `cannot_pin`,
//   one signed out with a CLI login) and GET/PUT /api/code/policy (the §3.3 profile; Always for a write answers 400). A chat message containing 'cloud-answer' streams
//   `answered_by` (kind cloud) and one containing 'busy-lane' streams an `overflow` event, so the chip and the notice can be seen.
//   It also adds the free chat 'qa-disclosure' whose saved replies carry `answeredBy` and `overflow` (#291), so both show after a reload.
//   QA_AI_PANE=1 (S3c) turns aiPane + aiProviders on with the AI pane's provider detail data: two named machines (Apphost runs the app, MODELHOST the engine), the
//   engine's status with a version note, a chat model that failed to load and helper models, a LAN engine on MODELHOST with a colour, and PUT /api/providers/{id}
//   that keeps every field left out. POST /api/providers/test fails for an address containing 'unreachable'. With QA_ENGINE_VIEW=1 as well (S4), GET /api/engine/devices adds
//   MODELHOST's readings (a card that runs models, one that does not, RAM) and the budget answer carries the automatic figure, for the engine Status block.
//   QA_CATALOG=1 (S5) turns modelCatalog on (use with QA_AI_PANE=1 and QA_ENGINE_VIEW=1; both MODELHOST cards then run models): GET /api/model-manager/search finds four
//   synthetic repositories (one that fits, one with a quant per fit state, one too big for MODELHOST, one whose files carry no size); a download from them counts real
//   bytes up (a 20 GB file over QA_CATALOG_DL_MS, default 12000 ms; smaller ones faster, at least 3 s), can be cancelled, and when it finishes queues an auto-tune (GET /api/models/autotune/queue) with what the
//   model card said; it waits for POST /api/models/autotune/queue/{id}/start. GET /api/qa-catalog counts the starts; POST /api/qa-catalog {unknownJob:true}
//   adds a running download whose size is not known.
//   QA_MODEL_PLAN=1 (use with QA_CATALOG=1) serves the placement routes: GET /api/models/hardware (two 16 GiB cards, 40 GiB of RAM for models), POST
//   /api/models/plan (a scripted plan for the repository's file under the asked mode) and GET /api/model-manager/card.
//   QA_WORKSPACES=hermes,n8n serves those apps on /app/<id>/ for the workspace switcher; POST /api/qa-workspaces {down:[..]} / {up:[..]} stops and starts one.
//   QA_CLI_RUNNER=1 (#334) serves the subscription sign-in routes (/api/cli-providers…) with a fake login; see the block above http.createServer. Use with QA_AI_PANE=1.
//   QA_MAIL=1 serves a made-up mail service for Settings > Mail (mail-stub.cjs; POST /api/qa-mail sets what it says).
//   QA_SLOTS=1|routing serves "Who answers what" (/api/providers/slots, /slots/{slot}, /slots/status; aiPane + aiProviders on, routing = aiSlots on); POST /api/qa-slots-bump is an edit made elsewhere (the next save answers 409); POST /api/qa-slots-damage makes the stored slots unreadable (500 slots_damaged until Reset all); POST /api/qa-slots-conflict puts two always-loaded slots on one card without a write (both read device_conflict).
'use strict';
const http = require('node:http');
const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

// G5 Your data: a minimal stored ZIP holding one file, so the export can be downloaded and chosen again for the import (synthetic).
function crc32(buf) { let c, crc = 0xffffffff; for (let n = 0; n < buf.length; n++) { c = (crc ^ buf[n]) & 0xff; for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; crc = (crc >>> 8) ^ c; } return (crc ^ 0xffffffff) >>> 0; }
function zipStored(name, content) {
  const data = Buffer.from(content), nm = Buffer.from(name), crc = crc32(data);
  const local = Buffer.alloc(30); local.writeUInt32LE(0x04034b50, 0); local.writeUInt16LE(20, 4); local.writeUInt32LE(crc, 14); local.writeUInt32LE(data.length, 18); local.writeUInt32LE(data.length, 22); local.writeUInt16LE(nm.length, 26);
  const cen = Buffer.alloc(46); cen.writeUInt32LE(0x02014b50, 0); cen.writeUInt16LE(20, 4); cen.writeUInt16LE(20, 6); cen.writeUInt32LE(crc, 16); cen.writeUInt32LE(data.length, 20); cen.writeUInt32LE(data.length, 24); cen.writeUInt16LE(nm.length, 28);
  const centralAt = local.length + nm.length + data.length;
  const end = Buffer.alloc(22); end.writeUInt32LE(0x06054b50, 0); end.writeUInt16LE(1, 8); end.writeUInt16LE(1, 10); end.writeUInt32LE(cen.length + nm.length, 12); end.writeUInt32LE(centralAt, 16);
  return Buffer.concat([local, nm, data, cen, nm, end]);
}

// #231: QA_MANY_SESSIONS=1 answers 307 synthetic sessions, one flagged `current: true` and placed mid-list; QA_MANY_SESSIONS=noflag
// answers the same 307 with no `current` flag (an older server). Unset: the two-session default.
// QA_DEVICES=1: six devices with real browser texts, which signing out really removes. QA_DEVICES=some keeps one of the others, QA_DEVICES=fail refuses with 500.
const DEVICES = process.env.QA_DEVICES || '';
const A83_B = process.env.QA_A83_B === '1';
const chromeText = 'AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0';
let qaDevices = !DEVICES ? null : [
  ['d1', 4 * 60000, `Mozilla/5.0 (Windows NT 10.0; Win64; x64) ${chromeText} Safari/537.36`],
  ['d2', 0, 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.1 Safari/605.1.15'],
  ['d3', 50 * 60000, 'Mozilla/5.0 (iPhone; CPU iPhone OS 26_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.1 Mobile/15E148 Safari/604.1'],
  ['d4', 26 * 3600000, 'Noevia/1.0 (Macintosh; Mac OS X 26.1)'],
  ['d5', 50 * 3600000, `Mozilla/5.0 (Linux; Android 16; SM-S931B) ${chromeText.replace('Chrome', 'SamsungBrowser/29.0 Chrome')} Mobile Safari/537.36`],
  ['d6', 75 * 3600000, 'synthetic-sync/2.4'],
].map(([id, ago, userAgent]) => ({ id, ago, userAgent, ...(id === 'd2' ? { current: true } : {}) }));
function qaSessions(now) {
  if (qaDevices) return qaDevices.map(({ ago, ...d }) => ({ ...d, createdAt: now - ago - 86400000, lastSeenAt: now - ago, expiresAt: now + 1e9 }));
  const mode = process.env.QA_MANY_SESSIONS || '';
  if (mode !== '1' && mode !== 'noflag') return [{ id: 's1', createdAt: now, lastSeenAt: now, expiresAt: now + 1e9, current: true }, { id: 's2', createdAt: now, lastSeenAt: now - 3600000, expiresAt: now + 1e9, userAgent: 'QA other browser' }];
  return Array.from({ length: 307 }, (_, i) => ({ id: `qa-s${i + 1}`, createdAt: now - (i + 1) * 90000, lastSeenAt: now - (i + 1) * 60000, expiresAt: now + 1e9, userAgent: `QA automated browser ${i + 1}`,
    ...(mode === '1' && i === 149 ? { current: true } : {}) }));
}

const PORT = Number(process.argv[2] || process.env.QA_PORT || 31520);
const DIST = path.resolve(process.env.QA_DIST || path.join(__dirname, '..', 'dist'));
// Two synthetic accounts, both with the password qa-v2-password: qa-v2 (administrator) and qa-member (a member, who must see no admin pages).
const ACCOUNTS = {
  'qa-v2': { id: 'u-qa', username: 'qa-v2', displayName: 'QA Tester', role: 'admin', disabled: false, diaryEnabled: true, onboarded: true },
  'qa-member': { id: 'u-qa-member', username: 'qa-member', displayName: 'QA Member', role: 'member', disabled: false, diaryEnabled: true, onboarded: true },
};
const ONBOARD = process.env.QA_ONBOARD || '';
if (ONBOARD === 'member' || ONBOARD === 'both') ACCOUNTS['qa-member'].onboarded = false;
if (ONBOARD === 'admin' || ONBOARD === 'both') ACCOUNTS['qa-v2'].onboarded = false;
let USER = ACCOUNTS['qa-v2'];
// POST /api/providers/test and POST /api/providers follow the real routes: a member is tested only for a row of their own (403 otherwise), a public address typed with no row is 400 (save first, test by id), and a member may save only the origins listed in QA_MEMBER_ORIGINS (comma-separated; else 400 "not approved").
// QA_MEMBER_CODE=1 (#218): the harness is on and a member's read of their own project's Code tab answers 200 (a repository, two tasks, one with a diff to read); every start, approve and cancel from a member still answers 403 (counted at /api/qa-member-acts). Without it a member's read answers 403, as the server did before the read-only view.
const MEMBER_CODE = process.env.QA_MEMBER_CODE === '1';
const CODE_ON = process.env.QA_CODE === '1' || process.env.QA_PIPELINE === '1' || MEMBER_CODE;
const RESEARCH = process.env.QA_RESEARCH || '';
const BROWSER = process.env.QA_BROWSER || '';
const ENGINE_VIEW = process.env.QA_ENGINE_VIEW === '1';
const PER_CHAT_MODEL = process.env.QA_PER_CHAT_MODEL === '1';
const MEMORY_SETTINGS = process.env.QA_MEMORY_SETTINGS === '1';
const STEER_QUEUE = process.env.QA_STEER_QUEUE === '1';
// Opt-in synthetic states, fixed at startup. No request can enable them; no inference or external action.
const AGENT_STATES = process.env.QA_AGENT_STATES === '1' && process.env.AGENTS_BACKEND === '1';
const steerQueueState = { queues: new Map(), ownedSessions: new Set(), activeRuns: new Map(), seq: 0, log: [], heldStreams: new Map() };
/** What a saved chat keeps of a model choice (noevia-rs B2): `routing` only auto or manual, `model` only a string (at most 400 characters) beside manual; a key sent as null clears it. Without the feature neither field is kept. */
const { mergeSaved } = require('../tests/client/chat-list-stub.cjs');
const keepModelChoice = (incoming, stored) => {
  const { routing: _r, model: _m, ...rest } = incoming;
  if (!PER_CHAT_MODEL) return rest;
  const had = stored || {};
  const routing = incoming.routing === undefined ? had.routing : incoming.routing;
  const model = incoming.model === undefined ? had.model : incoming.model;
  const manual = routing === 'manual' && typeof model === 'string' && model.length > 0 && model.length <= 400;
  return { ...rest, ...(routing === 'auto' || manual ? { routing } : {}), ...(manual ? { model } : {}) };
};
// QA_ENGINE_PLACEMENT (see the /api/engine/placement route): measured (the default), estimated, wide, nolayers or off.
// QA_ENGINE_ACTIVITY (the devices route's activity list): busy (the default), idle, unknown, or none (the server does not say).
// QA_ENGINE_BACKEND=1: the devices route answers the server's real shape (noevia#3618): one machine `engine`, unnamed devices, no GPU memory, windowMs, reason unsupportedDriver.
const PLACEMENT = process.env.QA_ENGINE_PLACEMENT || 'measured';
const PLACEMENT_NAMED = ENGINE_VIEW && ['measured', 'estimated', 'wide'].includes(process.env.QA_ENGINE_PLACEMENT || '');
const STUB_STARTED = Date.now();
const now = Date.now();
// QA_SLOTS=1|routing: the "Who answers what" slots routes (plan 2026-12-03-9slot-autorouter §1) with aiPane + aiProviders on; routing also turns aiSlots on
// (routingActive true, no "Not used for chat yet" banner). It follows the real routes (noevia-rs#882, contracts/http/provider-slots.v1.json): the generation
// starts at 0 and reset-all returns it to 0, a wrong method gets 405 with Allow, writes are parsed and checked in the server's order (invalid_body, kinds,
// device_conflict, device_unavailable unless ?force=1, ranges, overflow, delegate). The engine advertises gpu0, gpu1, both and cpu but no npu lane, so the
// Quick decisions seed (npu) reads device_unavailable. The Writing seed names a provider that is gone (admin: provider_missing with providerId and modelId null, as noevia-rs#902; member: answeredBy null).
// POST /api/qa-slots-damage makes the stored file unreadable: 500 slots_damaged until a confirmed reset-all.
const SLOTS = ['1', 'routing'].includes(process.env.QA_SLOTS || '') ? process.env.QA_SLOTS : '';
const SLOT_MODELS = [{ id: 'model-a', kind: 'chat' }, { id: 'model-b', kind: 'chat' }, { id: 'model-c', kind: 'chat' }, { id: 'model-decide', kind: 'decision' }, { id: 'model-embed', kind: 'embedding' }, { id: 'model-image', kind: 'image' }, { id: 'model-3d', kind: '3d' }, { id: 'model-draft', kind: 'drafter' }];
const SLOT_CLOUD_MODELS = [{ id: 'cloud-model-a', kind: 'chat' }];
const AI_PANE = process.env.QA_AI_PANE === '1';
const CATALOG = process.env.QA_CATALOG === '1';
const CATALOG_DL_MS = Number(process.env.QA_CATALOG_DL_MS || 12000);
const catGroup = (quant, path, bytes) => ({ shardBase: '', shards: null, bytes, quant, projector: false, files: [{ path, bytes }], fit: [] });
const CATALOG_REPOS = {
  'synthetic/Tiny-GGUF': [catGroup('Q4_K_M', 'Tiny-Q4_K_M.gguf', 2.49e9), catGroup('Q8_0', 'Tiny-Q8_0.gguf', 4.28e9)],
  'synthetic/Big-GGUF': [catGroup('Q4_K_M', 'Big-Q4_K_M.gguf', 20e9), catGroup('Q8_0', 'Big-Q8_0.gguf', 38e9), catGroup('F16', 'Big-F16.gguf', 75e9)],
  'synthetic/Huge-GGUF': [catGroup('Q4_K_M', 'Huge-Q4_K_M.gguf', 120e9)],
  'synthetic/Nosize-GGUF': [catGroup('Q4_K_M', 'Nosize-Q4_K_M.gguf', 0)],
  'community-lab/Whisper-Tiny-GGUF': [catGroup('Q4_K_M', 'Whisper-Tiny-Q4_K_M.gguf', 0.45e9)],
};
const CATALOG_TRUSTED = new Set(['synthetic']);
/** Moves each running synthetic download on by the clock; one that reaches its size is done, lands in the models folder and queues its auto-tune (waiting). */
function catalogAdvance() {
  for (const j of state.dlJobs) {
    if (j.status !== 'downloading' || !j.startedAt || !j.bytes) continue;
    j.downloaded = Math.min(j.bytes, Math.round(((Date.now() - j.startedAt) / Math.max(3000, (CATALOG_DL_MS * j.bytes) / 20e9)) * j.bytes));
    if (j.downloaded < j.bytes) continue;
    j.status = 'done'; (state.catalogHave ||= []).push(j.filename);
    (state.tuneQueue ||= []).push({ id: `tune-${state.tuneQueue.length + 1}`, model: j.filename.replace(/\.gguf$/, ''), repo: j.repo, file: j.filename, state: 'waiting',
      card: { sampling: { temperature: 0.7, top_p: 0.95, top_k: 40 }, kind: 'chat', chatTemplate: true, contextLength: 32768 } });
  }
}
const AI_PANE_ENGINE_MODELS = [{ id: 'Synthetic-Chat-26B', kind: 'chat' }, { id: 'Synthetic-Vision-4B', kind: 'vision' }, { id: 'Synthetic-Broken-8B', kind: 'chat', failed: true, failedReason: 'The engine stopped while loading it (exit code 1).' },
  { id: 'dspark-Synthetic-Chat-26B', kind: 'drafter' }, { id: 'Synthetic-Embed', kind: 'embedding' }, { id: 'Synthetic-Rerank', kind: 'reranker' }, { id: 'Synthetic-Decide', kind: 'decision' }];
const SLOT_DEVICES = [{ lane: 'gpu0', label: 'GPU0 · PCIe 5 x8', vramCapMiB: 15500 }, { lane: 'gpu1', label: 'GPU1 · PCIe 4 x4', vramCapMiB: 15500 }, { lane: 'both', label: 'GPU0 + GPU1', vramCapMiB: 31000 }, { lane: 'cpu', label: 'CPU', vramCapMiB: null }];
const SLOT_ORDER = ['system_one', 'retrieval', 'fast_worker', 'code_rag', 'creative', 'sota_local', 'image_gen', 'design_3d', 'cloud_frontier'];
const SLOT_KINDS = { chat: ['chat', 'vision'], decision: ['chat', 'vision', 'decision'], retrieval: ['embedding', 'reranker'], tool: ['image', '3d'] };
const SLOT_RULE = {
  system_one: { residency: ['resident'], pin: ['npu', 'cpu', 'gpu1'], kinds: SLOT_KINDS.decision },
  retrieval: { residency: ['resident'], pin: ['cpu', 'npu', 'gpu1'], kinds: SLOT_KINDS.retrieval },
  fast_worker: { residency: ['resident'], pin: ['gpu1', 'gpu0'], kinds: SLOT_KINDS.chat },
  code_rag: { residency: ['resident'], pin: ['gpu0', 'gpu1'], kinds: SLOT_KINDS.chat },
  creative: { residency: ['on_demand'], pin: ['gpu0', 'gpu1', 'cloud'], kinds: SLOT_KINDS.chat, delegate: true },
  sota_local: { residency: ['on_demand'], pin: ['both', 'gpu0'], kinds: SLOT_KINDS.chat, delegate: true },
  image_gen: { residency: ['job_only'], pin: ['gpu1', 'gpu0', 'cloud'], kinds: SLOT_KINDS.tool },
  design_3d: { residency: ['job_only'], pin: ['gpu1', 'gpu0', 'cloud'], kinds: SLOT_KINDS.tool },
  cloud_frontier: { residency: ['on_demand'], pin: ['cloud'], kinds: SLOT_KINDS.chat, delegate: true },
};
const slotPolicy = (residency, devicePin, extra = {}) => ({ residency, devicePin, minComplexityThreshold: 0, minPromptTokens: 0, idleTtlSeconds: residency === 'resident' ? null : 600, overflowOrder: [], plannerDelegateSlot: null, allowUserOverride: true, maxSwapWaitMs: 20000, ...extra });
const SLOT_SEED = {
  system_one: { providerId: 'qa-prov-default', modelId: 'model-decide', policy: slotPolicy('resident', 'npu') },
  retrieval: { providerId: 'qa-prov-default', modelId: 'model-embed', policy: slotPolicy('resident', 'cpu') },
  fast_worker: { providerId: 'qa-prov-default', modelId: 'model-b', policy: slotPolicy('resident', 'gpu1') },
  code_rag: { providerId: 'qa-prov-default', modelId: 'model-c', policy: slotPolicy('resident', 'gpu0', { overflowOrder: ['fast_worker'] }) },
  creative: { providerId: 'qa-prov-gone', modelId: 'model-c', policy: slotPolicy('on_demand', 'gpu1', { minComplexityThreshold: 40, overflowOrder: ['fast_worker'] }) },
  sota_local: { providerId: 'qa-prov-default', modelId: 'model-a', policy: slotPolicy('on_demand', 'both', { minComplexityThreshold: 70, plannerDelegateSlot: 'fast_worker', overflowOrder: ['fast_worker'] }) },
  image_gen: { providerId: null, modelId: null, policy: slotPolicy('job_only', 'gpu1') },
  design_3d: { providerId: null, modelId: null, policy: slotPolicy('job_only', 'gpu1') },
  cloud_frontier: { providerId: null, modelId: null, policy: slotPolicy('on_demand', 'cloud', { overflowOrder: ['fast_worker'], plannerDelegateSlot: 'fast_worker' }) },
};
const SLOTS_DAMAGED = 'provider-slots.json is damaged; nothing was changed.';
const slotErr = (code, error, slot, field, status = 400) => ({ status, body: { error, code, ...(slot ? { slot } : {}), ...(field ? { field } : {}) } });
// The provider facts the real routes read: every row is selectable here; cloud = an OpenAI-compatible driver; the catalogue is the provider status list.
function slotProvider(id) {
  const x = state.providers.find((row) => row.id === id);
  if (!x) return null;
  const cloud = x.driver === 'openai';
  return { id, enabled: x.enabled !== false, cloud, driverLabel: cloud ? 'OpenAI-compatible cloud' : 'Noevia engine', catalogue: id === 'qa-prov-default' ? SLOT_MODELS : id === 'qa-prov' ? SLOT_CLOUD_MODELS : null };
}
const slotLaneAdvertised = (lane) => lane === 'cloud' || SLOT_DEVICES.some((d) => d.lane === lane);
const slotUnset = (r) => !r.providerId && !r.modelId;
const slotSeed = (slot) => ({ enabled: !!SLOT_SEED[slot].providerId, providerId: SLOT_SEED[slot].providerId, modelId: SLOT_SEED[slot].modelId, policy: { ...SLOT_SEED[slot].policy, overflowOrder: [...SLOT_SEED[slot].policy.overflowOrder] } });
const slotEffective = (stored) => Object.fromEntries(SLOT_ORDER.map((slot) => [slot, stored[slot] || slotSeed(slot)]));
function slotModelKnown(r) {
  const prov = r.providerId ? slotProvider(r.providerId) : null;
  return r.modelId && prov && prov.catalogue ? prov.catalogue.some((m) => m.id === r.modelId) : null;
}
// Like the server's view::problems (noevia-rs#890): device_conflict is recomputed on every read from the whole set, so a clash that appears without a
// slot write (POST /api/qa-slots-conflict, the server's "a seeded slot's role appears in the defaults" case) is reported on both rows.
function slotProblems(r, slot, eff) {
  if (!r.providerId) return [];
  const prov = slotProvider(r.providerId);
  const out = [];
  if (!prov) out.push('provider_missing');
  else if (!prov.enabled) out.push('provider_disabled');
  else if (slotModelKnown(r) === false) out.push('model_missing');
  if (!slotLaneAdvertised(r.policy.devicePin)) out.push('device_unavailable');
  if (slotOccupiesLane(r) && SLOT_ORDER.some((o) => o !== slot && slotOccupiesLane(eff[o]) && eff[o].policy.devicePin === r.policy.devicePin)) out.push('device_conflict');
  return out;
}
// `redact` false is the stored binding before the admin view hides it (the member body is built from that, as the server's member view is).
function slotRows({ redact = true } = {}) {
  const eff = slotEffective(state.slots.stored);
  return SLOT_ORDER.map((slot) => {
    const r = eff[slot];
    const prov = r.providerId ? slotProvider(r.providerId) : null;
    const problems = slotProblems(r, slot, eff);
    // noevia-rs#902 R3: a slot whose provider is gone (or not in this viewer's view) comes back with providerId and modelId null, so a gone provider and
    // another account's private one read the same.
    const hidden = redact && problems.includes('provider_missing');
    return { slot, source: state.slots.stored[slot] ? 'stored' : SLOT_SEED[slot].providerId ? 'seeded' : 'unset', enabled: r.enabled, providerId: hidden ? null : r.providerId, driver: prov ? state.providers.find((x) => x.id === r.providerId).driver || null : null, modelId: hidden ? null : r.modelId, modelKnown: hidden ? null : slotModelKnown(r), policy: r.policy, problems };
  });
}
const HARNESSES_ON = process.env.QA_HARNESSES === '1';
const QA_HARNESSES = [
  { id: 'qa-harness-a', label: 'QA harness A', available: true, reason: null, authModes: ['local', 'api_key'], signedIn: false, localEndpoint: true, version: '1.4.0' },
  { id: 'qa-harness-b', label: 'QA harness B', available: true, reason: null, authModes: ['api_key', 'cli_login'], signedIn: false, localEndpoint: false, version: '0.9.2' },
  { id: 'qa-harness-c', label: 'QA harness C', available: true, reason: null, authModes: ['cli_login'], signedIn: true, localEndpoint: true, version: '2.1.0' },
  { id: 'qa-harness-d', label: 'QA harness D', available: false, reason: 'cannot_pin', authModes: ['cli_login'], signedIn: false, localEndpoint: true, version: '0.3.1' },
];
const POLICY_CATS = ['read_workspace', 'edit_workspace', 'shell', 'network', 'read_outside_workspace', 'mcp_tools', 'os_actions'];
const POLICY_WRITES = new Set(['edit_workspace', 'shell', 'os_actions']);
const slotsBody = () => ({ generation: state.slots.generation, routingActive: SLOTS === 'routing', slots: slotRows() });
const slotState = (r) => {
  if (slotUnset(r)) return 'unset';
  const prov = r.providerId ? slotProvider(r.providerId) : null;
  if (r.policy.devicePin === 'cloud' || (prov && prov.cloud)) return 'cloud';
  if (!r.enabled || r.problems.length) return 'unavailable';
  return r.policy.residency === 'resident' ? 'resident' : 'idle_unloaded';
};
// The member body: who answers, never how. answeredBy is null when the slot's provider is not in view (gone, or another administrator's own).
const memberSlotsBody = () => ({ slots: slotRows({ redact: false }).map((r) => {
  const prov = r.providerId ? slotProvider(r.providerId) : null;
  return { slot: r.slot, enabled: r.enabled && !slotUnset(r), answeredBy: prov ? { kind: prov.cloud ? 'cloud' : 'local', label: prov.driverLabel } : null, modelId: prov ? r.modelId : null, residency: r.policy.residency };
}) });
function slotStatusBody(admin) {
  const rows = slotRows();
  const slots = rows.map((r) => ({ slot: r.slot, state: slotState(r), ...(admin ? { lane: slotUnset(r) ? null : r.policy.devicePin, since: null, lastServedAt: null, busyWith: null } : {}) }));
  if (!admin) return { slots };
  return { checkedAt: Date.now(), slots, devices: SLOT_DEVICES.map((d) => ({ lane: d.lane, label: d.label, loadedSlot: rows.find((r) => r.policy.devicePin === d.lane && r.policy.residency === 'resident' && slotState(r) === 'resident')?.slot ?? null, vramUsedMiB: null, vramCapMiB: d.vramCapMiB, lease: null })) };
}
const slotInteger = (v) => (typeof v === 'number' && Number.isInteger(v) ? v : null);
const slotOpaqueId = (s) => typeof s === 'string' && s.length > 0 && [...s].length <= 200 && !/[\u0000-\u001f\u007f-\u009f]/.test(s);
// One slot's patch, typed the way the server's Patch::parse is (a wrong type carries the field's own code; an unknown key is invalid_body).
function slotParsePatch(slot, v, skipGeneration) {
  if (!v || typeof v !== 'object' || Array.isArray(v)) return { err: slotErr('invalid_body', 'slot patch must be an object', slot) };
  const patch = {};
  for (const [key, val] of Object.entries(v)) {
    if (key === 'generation' && skipGeneration) continue;
    if (key === 'enabled') { if (typeof val !== 'boolean') return { err: slotErr('invalid_body', 'enabled must be true or false', slot, 'enabled') }; patch.enabled = val; }
    else if (key === 'providerId') { if (val !== null && !slotOpaqueId(typeof val === 'string' ? val.trim() : val)) return { err: slotErr('unknown_provider', 'no such provider', slot, 'providerId') }; patch.providerId = val === null ? null : val.trim(); }
    else if (key === 'modelId') { if (val !== null && !slotOpaqueId(val)) return { err: slotErr('model_missing', 'model is not served', slot, 'modelId') }; patch.modelId = val; }
    else if (key === 'policy') {
      if (!val || typeof val !== 'object' || Array.isArray(val)) return { err: slotErr('invalid_body', 'policy must be an object', slot, 'policy') };
      const pol = {};
      for (const [k, x] of Object.entries(val)) {
        const field = `policy.${k}`;
        if (k === 'residency') { if (!['resident', 'on_demand', 'job_only'].includes(x)) return { err: slotErr('residency_not_allowed', 'residency not allowed', slot, field) }; }
        else if (k === 'devicePin') { if (!['gpu0', 'gpu1', 'both', 'npu', 'cpu', 'cloud'].includes(x)) return { err: slotErr('device_not_allowed', 'device not allowed', slot, field) }; }
        else if (['minComplexityThreshold', 'minPromptTokens', 'maxSwapWaitMs'].includes(k)) { if (slotInteger(x) === null) return { err: slotErr('threshold_range', 'value out of range', slot, field) }; }
        else if (k === 'idleTtlSeconds') { if (x !== null && slotInteger(x) === null) return { err: slotErr('ttl_range', 'idleTtlSeconds out of range', slot, field) }; }
        else if (k === 'overflowOrder') { if (!Array.isArray(x) || x.some((e) => typeof e !== 'string')) return { err: slotErr('overflow_invalid', 'overflowOrder is invalid', slot, field) }; }
        else if (k === 'plannerDelegateSlot') { if (x !== null && typeof x !== 'string') return { err: slotErr('delegate_invalid', 'plannerDelegateSlot is invalid', slot, field) }; }
        else if (k === 'allowUserOverride') { if (typeof x !== 'boolean') return { err: slotErr('invalid_body', 'allowUserOverride must be true or false', slot, field) }; }
        else return { err: slotErr('invalid_body', 'unknown field', slot, field) };
        pol[k] = x;
      }
      patch.policy = pol;
    } else return { err: slotErr('invalid_body', 'unknown field', slot, key) };
  }
  return { patch };
}
function slotGeneration(obj) { return Number.isSafeInteger(obj.generation) && obj.generation >= 0 ? obj.generation : null; }
function slotParseWrite(one, b) {
  if (one !== null) {
    if (!SLOT_RULE[one]) return { err: { status: 400, body: { error: 'unknown slot', code: 'unknown_slot', slot: one } } };
    if (!b || typeof b !== 'object' || Array.isArray(b)) return { err: slotErr('invalid_body', 'request body must be a JSON object') };
    const generation = slotGeneration(b);
    if (generation === null) return { err: slotErr('generation_required', 'generation required') };
    const r = slotParsePatch(one, b, true);
    return r.err ? r : { generation, patches: [[one, r.patch]] };
  }
  if (!b || typeof b !== 'object' || Array.isArray(b)) return { err: slotErr('invalid_body', 'request body must be a JSON object') };
  const generation = slotGeneration(b);
  if (generation === null) return { err: slotErr('generation_required', 'generation required') };
  const extra = Object.keys(b).find((k) => k !== 'generation' && k !== 'slots');
  if (extra) return { err: slotErr('invalid_body', 'unknown field', '', extra) };
  if (!b.slots || typeof b.slots !== 'object' || Array.isArray(b.slots)) return { err: slotErr('invalid_body', 'slots must be an object', '', 'slots') };
  const bad = Object.keys(b.slots).find((k) => !SLOT_RULE[k]);
  if (bad) return { err: { status: 400, body: { error: 'unknown slot', code: 'unknown_slot', slot: bad } } };
  const patches = [];
  for (const slot of SLOT_ORDER) {
    if (!(slot in b.slots)) continue;
    const r = slotParsePatch(slot, b.slots[slot], false);
    if (r.err) return r;
    patches.push([slot, r.patch]);
  }
  return { generation, patches };
}
// Patch::apply_to: clearing either id unsets the slot; giving an unset slot a provider without `enabled` turns it on.
function slotApply(rec, patch) {
  const r = { ...rec, policy: { ...rec.policy, overflowOrder: [...rec.policy.overflowOrder] } };
  const wasUnset = slotUnset(r);
  if (patch.providerId === null || patch.modelId === null) { r.providerId = null; r.modelId = null; r.enabled = false; }
  else {
    if (patch.providerId !== undefined) r.providerId = patch.providerId;
    if (patch.modelId !== undefined) r.modelId = patch.modelId;
    if (wasUnset && !slotUnset(r) && patch.enabled === undefined) r.enabled = true;
  }
  if (patch.enabled !== undefined) r.enabled = patch.enabled && !slotUnset(r);
  if (patch.policy) Object.assign(r.policy, patch.policy);
  return r;
}
const slotOccupiesLane = (r) => r.enabled && !slotUnset(r) && r.policy.residency === 'resident' && ['gpu0', 'gpu1'].includes(r.policy.devicePin);
function slotReaches(eff, from, goal) {
  const seen = []; const stack = [from];
  while (stack.length) {
    const at = stack.pop();
    for (const t of (eff[at]?.policy.overflowOrder || []).filter((e) => SLOT_RULE[e])) {
      if (t === goal) return true;
      if (!seen.includes(t)) { seen.push(t); stack.push(t); }
    }
  }
  return false;
}
// validate.rs check_slot, in its order, for each changed slot against the whole effective set.
function slotValidate(eff, changed, force) {
  for (const slot of SLOT_ORDER.filter((s) => changed.includes(s))) {
    const r = eff[slot]; const pol = r.policy; const rule = SLOT_RULE[slot];
    let prov = null;
    if (r.providerId) {
      prov = slotProvider(r.providerId);
      if (!prov) return slotErr('unknown_provider', 'no such provider', slot, 'providerId');
      if (!prov.enabled) return slotErr('provider_disabled', 'provider is disabled', slot, 'providerId');
      if (!r.modelId) return slotErr('model_missing', 'model is not served', slot, 'modelId');
      if (prov.catalogue) {
        const found = prov.catalogue.find((m) => m.id === r.modelId);
        if (!found) return slotErr('model_missing', 'model is not served', slot, 'modelId');
        if (!rule.kinds.includes(found.kind)) return slotErr('kind_mismatch', 'model kind does not fit this slot', slot, 'modelId');
      }
    } else if (r.modelId) return slotErr('unknown_provider', 'no such provider', slot, 'providerId');
    if (!rule.residency.includes(pol.residency)) return slotErr('residency_not_allowed', 'residency not allowed', slot, 'policy.residency');
    if (!rule.pin.includes(pol.devicePin) || (prov && prov.cloud !== (pol.devicePin === 'cloud'))) return slotErr('device_not_allowed', 'device not allowed', slot, 'policy.devicePin');
    if (slotOccupiesLane(r) && SLOT_ORDER.some((o) => o !== slot && slotOccupiesLane(eff[o]) && eff[o].policy.devicePin === pol.devicePin)) return slotErr('device_conflict', 'another resident slot is pinned to this lane', slot, 'policy.devicePin');
    if (!force && !slotLaneAdvertised(pol.devicePin)) return slotErr('device_unavailable', 'the engine does not advertise this lane', slot, 'policy.devicePin');
    const ttl = pol.idleTtlSeconds;
    if (pol.residency === 'resident' ? ttl !== null : !(ttl !== null && ttl >= 60 && ttl <= 86400)) return slotErr('ttl_range', 'idleTtlSeconds out of range', slot, 'policy.idleTtlSeconds');
    for (const [k, max] of [['minComplexityThreshold', 100], ['minPromptTokens', 1000000], ['maxSwapWaitMs', 120000]]) {
      if (!(pol[k] >= 0 && pol[k] <= max)) return slotErr('threshold_range', 'value out of range', slot, `policy.${k}`);
    }
    const order = pol.overflowOrder;
    const overflowBad = () => slotErr('overflow_invalid', 'overflowOrder is invalid', slot, 'policy.overflowOrder');
    if (order.length > 4) return overflowBad();
    for (const [i, e] of order.entries()) {
      if (order.slice(0, i).includes(e)) return overflowBad();
      if (e.startsWith('cloud:')) { const c = slotProvider(e.slice(6)); if (!(c && c.enabled && c.cloud)) return overflowBad(); continue; }
      if (!SLOT_RULE[e] || e === slot || eff[e].policy.residency === 'job_only') return overflowBad();
    }
    if (slotReaches(eff, slot, slot)) return overflowBad();
    const d = pol.plannerDelegateSlot;
    if (d !== null && !(rule.delegate && SLOT_RULE[d] && d !== slot && eff[d].policy.residency === 'resident')) return slotErr('delegate_invalid', 'plannerDelegateSlot is invalid', slot, 'policy.plannerDelegateSlot');
  }
  return null;
}

const state = {
  // Recovery links made in Settings > Members that are not used yet, and the passwords set with them (person id → password).
  recoveryLinks: new Set(),
  resetPasswords: {},
  signedIn: false,
  freeChats: [
    { id: 'qa-c1', title: 'QA V2 KV offload notes', preview: 'hello', updatedAt: now - 12 * 60000, pinned: true },
    { id: 'qa-c2', title: 'QA V2 grocery plan', preview: 'plan', updatedAt: now - 2 * 3600000 },
    { id: 'qa-c3', title: 'QA V2 archived chat', preview: 'old', updatedAt: now - 5 * 86400000, archived: true },
    // G5: old enough for the retention preview to count it (the 30 and 90 day periods), so the confirmation has a real number to show.
    { id: 'qa-c4', title: 'QA V2 old chat from last summer', preview: 'old', updatedAt: now - 120 * 86400000 },
  ],
  projects: [
    { id: 'proj-qa1', name: 'QA HomeLab', goal: '', instructions: '', updatedAt: now - 60000, memories: ['Uses Unraid on the garage box', 'Backups run at night'], files: [{ name: 'dinner-plan.md', chars: 1200 }, { name: 'unraid-shares.csv', chars: 800 }], routing: PER_CHAT_MODEL ? 'manual' : 'auto', ...(PER_CHAT_MODEL ? { model: 'Synthetic-27B' } : {}), chats: process.env.QA_MANY_PROJECT_CHATS === '1' ? Array.from({ length: 10 }, (_, i) => ({ id: `qa-p${i + 1}`, title: `QA V2 HomeLab chat ${i + 1}`, preview: 'notes', updatedAt: now - (i + 1) * 3600000 })) : [
      { id: 'qa-p1', title: 'QA V2 Unraid shares', preview: 'shares', updatedAt: now - 86400000 },
    ] },
    ...(process.env.QA_MANY_PROJECT_CHATS === '1' ? [{ id: 'proj-qa2', name: 'Alpha Notes', goal: 'Initial synthetic goal', icon: 'book', pinned: false, instructions: '', updatedAt: now - 7200000, memories: [], files: [], routing: 'auto', chats: [{ id: 'qa-p2a', title: 'Alpha first chat', preview: 'alpha', updatedAt: now - 7200000 }] }] : []),
  ],
  history: {
    'qa-c1': [
      { role: 'user', content: 'QA: how should I offload KV for the 27B?' },
      { role: 'assistant', content: 'Synthetic answer: keep f16 KV on the second card and spill the rest to RAM.', model: 'Synthetic-27B', reasoning: 'Synthetic thinking.', reasoningMs: 2100, routingDecision: { offered: [{ id: 'fast', label: 'x' }, { id: 'smart', label: 'y' }, { id: 'code', label: 'z' }], scores: { fast: 0.11, smart: 0.8123, code: 0.0577 }, selectedRole: 'smart', effectiveRole: 'smart', backend: 'decision-service', model: null, calibrated: false, latencyMs: 38, status: 'accepted', fallbackReason: null }, stats: { tokensPerSecond: 41.2, completionTokens: 18, elapsedMs: 900 } },
      { role: 'user', content: 'QA: and what about the second model?' },
      { role: 'assistant', content: 'Synthetic answer: keep it unloaded until it is needed.', model: 'Synthetic-27B' },
      { role: 'user', content: 'QA: how much RAM does that leave?' },
      { role: 'assistant', content: 'Synthetic answer: about 20 GB stays free.', model: 'Synthetic-27B' },
    ],
    'qa-c2': [{ role: 'user', content: 'QA: add milk and eggs to my grocery plan file.' }],
    // Enough turns that Compact is offered (a chat needs six messages), and a project chat with a little history so switching Chat/Task asks first.
    'qa-p1': [{ role: 'user', content: 'QA: which share should hold the backups?' }, { role: 'assistant', content: 'Synthetic answer: put the backups on a share that is not exported to the network.', model: 'Synthetic-27B' }],
  },
  revision: {},
  // C7: a write the assistant asked permission for, kept by the server while its turn waits. Chat "QA V2 grocery plan" (qa-c2) ends on the person's own message with this question open.
  // G13/G14: the people list and server feature switches (administrator only; a member gets 403 like the real server). Synthetic names only.
  people: [
    { id: 'u-qa', username: 'qa-v2', displayName: 'QA Tester', role: 'admin', disabled: false },
    { id: 'u-qa-member', username: 'qa-member', displayName: 'QA Member', role: 'member', disabled: false },
    { id: 'u-qa-sam', username: 'qa-sam', displayName: 'QA Sam', role: 'member', disabled: false },
    { id: 'u-qa-off', username: 'qa-off', displayName: 'QA Switched Off', role: 'member', disabled: true },
  ],
  // QA_ALL_FEATURES=on|off: the server's whole catalogue, every switch on or off, instead of the four below.
  features: process.env.QA_ALL_FEATURES ? require('../../rs/contracts/features/catalog.json').features.map((f) => ({ id: f.id, name: f.id, label: f.label, description: f.description, enabled: process.env.QA_ALL_FEATURES === 'on', source: 'default', locked: false, env: f.env, experimental: f.experimental })) : [
    { id: 'previews', name: 'previews', label: 'Previews', description: 'Show previews of files in chat.', enabled: true, source: 'admin', locked: false, env: 'QA_PREVIEWS' },
    { id: 'deepResearch', name: 'deepResearch', label: 'Deep research', description: 'Let the assistant research a question for a long time.', enabled: false, source: 'default', locked: false, env: 'QA_DEEP_RESEARCH', pendingRestart: false },
    { id: 'kiwix', name: 'kiwix', label: 'Offline encyclopedia', description: 'Search an offline encyclopedia.', enabled: false, source: 'env', locked: true, env: 'QA_KIWIX' },
    { id: 'toolRouter', name: 'toolRouter', label: 'Tool router test', description: 'Try a new way to pick tools.', enabled: false, source: 'default', locked: false, env: 'QA_TOOL_ROUTER', experimental: true },
  ],
  // F3/F4/F10 Engine > Models admin (synthetic; state in memory so load, unload, delete and the budget survive a reload). QA_BUSY_UNLOAD=1 makes
  // Synthetic-27B refuse a plain unload as "answering a request"; QA_FAIL_MODELS=1 makes load, unload and delete answer 500.
  models: [
    { name: 'Synthetic-27B', sizeGB: 17.1, loaded: true, labels: [], maxContext: 131072, suggested: true, longVariant: 'Synthetic-27B-long', mtp: { supported: true, enabled: false, reason: '' }, source: 'cache' },
    { name: 'Synthetic-Flash', sizeGB: 9.4, loaded: false, labels: [], maxContext: 65536, suggested: false, source: 'cache' },
    { name: 'Synthetic-Embed', sizeGB: 0.6, loaded: true, labels: ['embedding'], maxContext: 8192, suggested: false, sidecarProtected: true },
    { name: 'Synthetic-Gone-3B', sizeGB: null, loaded: false, failed: true, missingFile: true, labels: [], maxContext: null, suggested: false },
    // QA_FAILED_LOAD=1: a model whose file is there but whose last load failed (Settings > Automatic roles still offers it, marked).
    // QA_ROLE_SYSTEM=creative: the system model, flagged by the server's own `system` field (installed, but a role cannot hold it).
    ...(process.env.QA_ROLE_SYSTEM ? [{ name: 'Synthetic-System-1B', sizeGB: 1.1, loaded: true, labels: [], maxContext: 8192, suggested: false, system: true }] : []),
    ...(process.env.QA_FAILED_LOAD === '1' ? [{ name: 'Synthetic-Flaky-7B', sizeGB: 6.2, loaded: false, failed: true, labels: [], maxContext: 32768, suggested: false, source: 'cache' }] : []),
    // Engine > Live (QA_ENGINE_VIEW=1): the server's own system flag marks the router; the look-alike has a system-sounding name and no flag, so it must get no System one chip.
    ...(process.env.QA_ENGINE_VIEW === '1' ? [
      { name: 'Synthetic-Router', sizeGB: 1.2, loaded: true, labels: [], maxContext: 8192, suggested: false, system: true, sidecarProtected: true },
      { name: 'Synthetic-System-One-Lookalike', sizeGB: 2.2, loaded: true, labels: [], maxContext: 16384, suggested: false, source: 'cache' },
    ] : []),
    ...(A83_B ? [
      { name: 'Synthetic-Hand-Tuned', sizeGB: 12.4, loaded: false, labels: [], maxContext: 65536, suggested: false, source: 'cache' },
    ] : []),
    // Models & connections: more entries whose file the app cannot see (the library folder case), so the folded group shows a count.
    ...Array.from({ length: Number(process.env.QA_MISSING || 0) }, (_, i) => ({ name: `Synthetic-Library-${i + 1}`, sizeGB: null, loaded: false, failed: true, missingFile: true, labels: [], maxContext: null, suggested: false })),
  ],
  // Get a model, and a model link pasted into Available: one repository they can open (outside the QA_CATALOG repositories), a download queue and the models disk.
  hfRepo: { repo: 'synthetic/Tiny-GGUF', groups: [
    { shardBase: '', shards: null, bytes: 2.49e9, quant: 'Q4_K_M', projector: false, files: [{ path: 'Tiny-Q4_K_M.gguf', bytes: 2.49e9 }], fit: [{ name: 'GPU', verdict: 'fits' }] },
    { shardBase: '', shards: null, bytes: 4.28e9, quant: 'Q8_0', projector: false, files: [{ path: 'Tiny-Q8_0.gguf', bytes: 4.28e9 }], fit: [{ name: 'GPU', verdict: 'tight' }] },
    { shardBase: 'BF16/Tiny-BF16', shards: 2, bytes: 16.1e9, quant: 'BF16', projector: false, files: [{ path: 'BF16/Tiny-BF16-00001-of-00002.gguf', bytes: 8e9 }], fit: [{ name: 'GPU', verdict: 'oom' }] },
  ] },
  dlJobs: [],
  // QA_AI_PANE=1 (S4): the automatic figure of plan 2026-12-01-auto-memory-cap §3: VRAM 31.8 + min(RAM 61.5 − 8 − 10.5, engine limit 40) = 71.8 GiB.
  inferenceBudget: { budgetGib: 24, source: 'deployment', defaultGib: 24, minGib: 4, maxGib: 96, ...(AI_PANE ? { auto: { gib: 71.8, vramGib: 31.8, ramTotalGib: 61.5, reserveGib: 8, otherServicesGib: 10.5, engineLimitGib: 40, machine: 'modelhost' } } : {}) },
  idleUnload: { seconds: 900, source: 'default', fallbackSeconds: null, defaultSeconds: 900, minSeconds: 60, maxSeconds: 86400, applied: true },
  // G16 Backups and G15 Web address (administrator only; synthetic). State lives in memory, so Back up now, Check, Connect and the
  // address changes survive a reload. QA_FAIL_BACKUP=1 makes every backup action answer 500 so the failure wording can be seen.
  backup: {
    enabled: true, ready: true, reason: null, busy: null, schedule: 'daily', retention: '', destination: 'Synthetic S3 bucket qa-backups', paths: 3,
    scheduleHour: 3, retentionPolicy: { daily: 7, weekly: 4, monthly: 6 },
    lastBackup: { at: now - 20 * 3600000, id: 'qa-b1', files: 1234, uploadedBytes: 5 * 1024 * 1024 },
    lastVerify: { at: now - 3 * 86400000, verifiedAt: now - 3 * 86400000, id: 'qa-b1', files: 40 }, lastError: null, snapshots: 12,
    google: { configured: true, state: 'disconnected' },
  },
  webAddress: { origin: 'https://noevia.qa.invalid', source: 'settings', previous: ['https://old.qa.invalid'], rpId: 'noevia.qa.invalid' },
  // Synthetic QA service tokens (Settings > Service tokens). Values are returned once on POST and never kept in GET.
  serviceTokens: [
    {
      id: '0123456789abcdef0123456789abcdef',
      label: 'qa-n8n',
      scopes: ['agent', 'chat'],
      ownerClass: false,
      createdAt: Date.now() - 12 * 86400000,
      lastUsedAt: Date.now() - 2 * 3600000,
      expiresAt: Date.now() + 78 * 86400000,
    },
    {
      id: 'fedcba9876543210fedcba9876543210',
      label: 'qa-hermes-seed',
      scopes: ['inference:local', 'inference:owner'],
      ownerClass: true,
      createdAt: Date.now() - 3 * 86400000,
      lastUsedAt: Date.now() - 1800000,
      expiresAt: Date.now() + 87 * 86400000,
    },
  ],
  approvals: [{ chat: 'qa-c2', id: 'qa-ap1', kind: 'write', card: { id: 'qa-ap1', name: 'write_file', args: '{"path":"Plans/groceries.md"}', target: 'Plans/groceries.md', targetKind: 'drive', provenance: [{ source: 'a web page', field: 'content' }] } }],
  reasoningDefault: 'default', reasoningMax: process.env.QA_MAX_EFFORT || 'high',
  // G9/G10/G12 Settings > Integrations (synthetic, in memory). Drive: a device-code sign-in that Google "approves" 5 seconds after Connect; a
  // Nextcloud sign-in that is handed over on the third check; providers and ChatGPT as the real routes shape them.
  drive: { id: 'gdrive', state: process.env.QA_CONNECT === 'drive' ? 'connected' : 'disconnected', email: process.env.QA_CONNECT === 'drive' ? 'qa.tester@gmail.com' : null, connectAt: 0,
    backup: { copyEnabled: false, copy: null, lastBackup: { at: now - 20 * 3600000, uploadedBytes: 5 * 1024 * 1024 } },
    tools: [{ name: 'drive_list', label: 'List files', write: false, mode: 'allow' }, { name: 'drive_read', label: 'Read a file', write: false, mode: 'ask' }, { name: 'drive_search', label: 'Search files', write: false, mode: 'ask' }, { name: 'drive_save', label: 'Save a file', write: true, mode: 'ask' }, { name: 'drive_delete', label: 'Delete a file', write: true, mode: 'block' }] },
  ncTools: [{ name: 'nc_list', label: 'List folders', write: false, mode: 'allow' }, { name: 'nc_read', label: 'Read a file', write: false, mode: 'ask' }, { name: 'nc_write', label: 'Write a file', write: true, mode: 'ask' }],
  storage: { kind: process.env.QA_STORAGE === 'legacy' ? 'local' : 'nextcloud', baseUrl: 'https://cloud.qa.invalid/remote.php/dav', username: 'qa', corpusRoot: 'Noevia/Diary', secretConfigured: true, secretNeedsReauth: process.env.QA_CONNECT !== 'drive' },
  ncPolls: 0,
  backupSlot: ['unclaimed', 'unreadable'].includes(process.env.QA_BACKUP_SLOT) ? process.env.QA_BACKUP_SLOT : null,
  providers: [
    { id: 'qa-prov-default', label: 'Local engine', baseUrl: 'http://engine.qa.invalid:8080/v1', isDefault: true, ...(SLOTS || AI_PANE ? { driver: 'noevia-engine', enabled: true } : {}), ...(AI_PANE ? { machineId: 'modelhost' } : {}) },
    { id: 'qa-prov', label: 'QA OpenAI', baseUrl: 'https://api.openai.com/v1', apiKeyMasked: 'sk-…qa42', defaultModel: 'qa-model', ...(SLOTS || AI_PANE ? { driver: 'openai', enabled: true } : {}), ...(AI_PANE ? { machineId: 'web', accentColor: null } : {}) },
    ...(AI_PANE ? [{ id: 'qa-prov-lan', label: 'QA LAN engine', baseUrl: 'http://10.0.0.42:8888/v1', apiKeyMasked: null, driver: 'openai-compatible', machineId: 'modelhost', enabled: true, accentColor: 'ink' }] : []),
    { id: 'qa-prov-shared', label: 'House service', baseUrl: 'http://house.qa.invalid:9/v1', shared: true },
  ],
  chatgpt: { state: 'disconnected', polls: 0 },
  slots: { generation: 0, stored: {}, damaged: false },
  routingDefault: 'auto',
  sampling: true,
  chatCalls: 0,
  // B11/B10 Settings > Devices (synthetic): app passwords per account (the password itself is returned once, never listed), file sharing and native-app sign-ins.
  appPasswords: [{ id: 'qa-ap1', name: 'QA Obsidian on laptop', scope: 'lan', createdAt: now - 20 * 86400000, lastUsedAt: now - 3600000 }],
  passkeys: [{ id: 'pk1', name: 'QA passkey', deviceType: 'multiDevice', backedUp: true, createdAt: now }],
  sharing: { scope: process.env.QA_SHARING === 'lan' ? 'lan' : 'off' },
  nativeDevices: [
    { id: 'qa-nd1', clientName: 'QA Noevia for Mac', createdAt: now - 9 * 86400000, lastUsedAt: now - 2 * 3600000, expiresAt: now + 80 * 86400000, ip: '10.250.0.50', userAgent: 'QA Mac app' },
    { id: 'qa-nd2', clientName: 'QA Noevia for iPhone', createdAt: now - 3 * 86400000, lastUsedAt: now - 86400000, expiresAt: now + 80 * 86400000, ip: null, userAgent: 'QA iPhone app' },
  ],
  prefs: { notifications: { replyFinished: true, approvalNeeded: true }, sendKey: 'enter', locale: 'system', setupDone: [], tools: { personal: [], off: [] } },
  decisions: [],
  // G2, G3, G5: each account's own records, kept per username (synthetic). QA_FAIL_ACCOUNT=1 makes every /api/account/{memory,instructions,retention} write answer 500 so the failure wording can be seen.
  mine: {},
  lastChat: null,
  research: { jobs: [] }, browser: { tasks: [] }, pipeline: { status: 'waiting_approval' }, skillsConflictDone: false,
  skills: [
    { file: 'weekly-review.md', hash: 'a1b2c3d4e5f60718293a', content: 'Read the notes I select and draft a weekly review.\nName the file each point came from.', name: 'Weekly review', description: 'Review decisions and next actions', version: '2', valid: true, error: '', status: 'review', missingTools: [], origin: { kind: 'project-file' }, scripts: [] },
    { file: 'meal-planner.md', hash: 'b2c3d4e5f6071829a3b4', content: 'Plan dinners for the week using what is in the pantry notes.', name: 'Meal planner', description: 'Weekly dinner plan', version: '2', valid: true, error: '', status: 'enabled', missingTools: ['nextcloud-notes'], origin: { kind: 'published', publisher: 'Example Skills', sourcePath: 'skills/meal-planner.md', retrievedAt: '2026-11-02T09:00:00Z' }, scripts: [] },
    { file: 'deploy-helper.md', hash: 'c3d4e5f607182930b4c5', content: 'Run the deploy steps for the garage server.', name: 'Deploy helper', description: 'Runs scripts', version: '1', valid: true, error: '', status: 'disabled', missingTools: [], origin: { kind: 'project-file' }, scripts: ['deploy.sh'] },
    { file: 'broken.md', hash: 'd4e5f60718293041c5d6', content: 'No header here.', name: '', description: '', version: '', valid: false, error: 'frontmatter missing', status: 'invalid', missingTools: [], origin: { kind: 'project-file' }, scripts: [] },
  ],
  codeTasks: [{ id: 'qa-t1', projectId: 'proj-qa1', projectName: 'QA HomeLab', title: 'QA synthetic code task', status: 'waiting_approval', stage: 'edit', updatedAt: now - 60000, approvalAction: 'write file' }, { id: 'qa-t2', projectId: 'proj-qa1', projectName: 'QA HomeLab', title: 'QA second task', status: 'running', stage: 'test', updatedAt: now - 30000, approvalAction: null }],
  // Agents (noevia#3423, S1 real shapes). AGENTS_BACKEND=1 serves them, AGENTS_BACKEND=off404 404s every /api/agents/* path.
  agentsFeed: [
    { id: '5f0c1d9e8a7b6c5d4e3f2a1b0c9d8e7f', kind: 'briefing', channel: 'brief', title: 'Daily brief', createdAt: now - 3600000, readAt: null, dismissedAt: null, runId: '9a8b7c6d5e4f3a2b1c0d9e8f7a6b5c4d',
      points: ['1 agent run finished since the last brief.', '0 unread feed items, 0 waiting for you.', 'Engine: chat-27b is loaded.'],
      links: [{ id: '9a8b7c6d5e4f3a2b1c0d9e8f7a6b5c4d', title: 'Daily brief', state: 'done' }], source: 'facts' },
    { id: '0a1b2c3d4e5f60718293a4b5c6d7e8f9', kind: 'update', channel: 'brief', title: 'Brief delayed: no model loaded', createdAt: now - 1800000, readAt: now - 1700000, dismissedAt: null, runId: '8b7c6d5e4f3a2b1c0d9e8f7a6b5c4d3e',
      body: 'The brief waits until a chat model is loaded. Noevia does not load one for it.',
      links: [{ id: '8b7c6d5e4f3a2b1c0d9e8f7a6b5c4d3e', title: 'Brief run', state: 'failed' }] },
    { id: '1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f', kind: 'update', channel: 'brief', title: 'Old run no longer listed', createdAt: now - 900000, readAt: null, dismissedAt: null, runId: 'ffffffffffffffffffffffffffffffff',
      body: 'This update links to a run that has been removed.', links: [{ id: 'ffffffffffffffffffffffffffffffff', title: 'Removed run', state: null }] },
  ],
  agentsRuns: [
    { id: '9a8b7c6d5e4f3a2b1c0d9e8f7a6b5c4d', title: 'Daily brief', channel: 'brief', state: 'done', elapsedMs: 4210, bucket: 'finished', trigger: 'manual', kind: 'brief', createdAt: now - 3600000, archived: false },
    { id: '8b7c6d5e4f3a2b1c0d9e8f7a6b5c4d3e', title: 'Brief run', channel: 'brief', state: 'failed', elapsedMs: 900, bucket: 'finished', trigger: 'manual', kind: 'brief', createdAt: now - 7200000, archived: false },
    { id: '7c6d5e4f3a2b1c0d9e8f7a6b5c4d3e2f', title: 'Older brief', channel: 'brief', state: 'done', elapsedMs: 3900, bucket: 'finished', trigger: 'schedule', kind: 'brief', createdAt: now - 86400000, archived: true },
  ],
  agentsSettings: { paused: false, fullAuto: process.env.QA_FULL_AUTO === '1', dailyTokenCap: 300000, usedToday: 508, runTokenCap: 50000, maxRunSecs: 600 },
  // QA switches, set with POST /api/qa-agents {noModel,busy,cap,fail500}.
  agentsFlags: { noModel: false, busy: false, cap: false, fail500: false, holdBusy: false },
  agentsLog: { list: [], detail: [], errors: [] },
  // Diary (synthetic days only). Each file is { content, version }; a save must carry the version it read (409 otherwise).
  // POST /api/qa-diary {failNext:'unavailable'|'unavailable-unsure'|'storage-login', externalEdit:{path,content}} sets a one-shot failure
  // or changes a day behind the editor's back (so the 409 path can be clicked).
  // H1/H2: Spaces (folders of pages; a page write carries the version it is based on and a stale one is a 409) and Assistants. Synthetic text only.
  spaces: {
    revision: 1, counter: 10, failNext: null,
    list: [
      { id: 'sp-notes', name: 'Meeting notes', createdAt: now - 20 * 86400000, updatedAt: now - 3600000 },
      { id: 'sp-recipes', name: 'Family recipes with a deliberately long name that has to wrap on a narrow phone screen', createdAt: now - 9 * 86400000, updatedAt: now - 2 * 86400000 },
      { id: 'sp-empty', name: 'Empty ideas', createdAt: now - 86400000, updatedAt: now - 86400000 },
    ],
    pages: {
      'sp-notes': [
        { id: 'pg-sync', title: 'Weekly sync', content: '# Weekly sync\n\nSynthetic notes.\n\n- Check the backups\n- Plan the garden\n', version: 'v1', savedBy: 'you', createdAt: now - 5 * 86400000, updatedAt: now - 3600000 },
        { id: 'pg-ideas', title: 'Ideas from the writer', content: 'A page an assistant wrote.', version: 'v1', savedBy: 'assistant', createdAt: now - 86400000, updatedAt: now - 7200000 },
      ],
      'sp-recipes': [{ id: 'pg-soup', title: 'Tomato soup', content: 'Tomatoes, salt, patience.', version: 'v1', savedBy: 'you', createdAt: now - 9 * 86400000, updatedAt: now - 2 * 86400000 }],
      'sp-empty': [],
    },
  },
  specialists: {
    revision: 1,
    list: [{ id: 'asst-writer', name: 'Writer', glyph: '✎', tint: 'primary', brief: 'You help me draft and tidy notes. Keep a calm, plain tone.', projectId: 'specialist-asst-writer', chatId: 'specialist-chat-asst-writer', spaces: ['sp-notes'], defaultSpace: 'sp-notes', toolboxes: ['web-search'], createdAt: now - 3 * 86400000, updatedAt: now - 3 * 86400000 }],
  },
  diaryConnectors: [{ id: 'dc-phone', name: 'Diary on my phone', createdAt: now - 12 * 86400000 }], diaryConnectorSeq: 1,
  diaryExtras: null,
  inferenceUp: process.env.QA_INFERENCE_DOWN !== '1',
  diaryStorage: { health: ['down', 'slow', 'backup-failed'].includes(process.env.QA_STORAGE) ? process.env.QA_STORAGE : 'ok', mode: process.env.QA_STORAGE === 'legacy' ? 'legacy' : 'managed', backup: 'complete', importCalls: 0 },
  diary: { trash: [], files: {
    'Garden plan.md': { content: '# Garden plan\n\nSynthetic plan: beans, tomatoes and a long row of herbs.\n\nSee also [[Notes/Ideas]] and [[Missing note]].\n', version: 'v1' },
    ...(process.env.QA_DIARY_TEMPLATES === '1' ? { 'Templates/Note.md': { content: '# {{title}}\n\n## Summary\n\n## Next steps\n', version: 'v1' } } : {}),
    'MEMORY.md': { content: '# Memory\n\nSynthetic standing notes.\n', version: 'v1' },
    'Notes/Ideas.md': { content: '# Ideas\n\nA synthetic idea that links back to [[Garden plan]].\n', version: 'v1' },
    'Notes/Reading list.md': { content: '# Reading list\n\n- A synthetic book\n', version: 'v1' },
    'Notes/Deep/Deeper.md': { content: '# Deeper\n\nA note three folders down.\n', version: 'v1' },
    ...Object.fromEntries(Array.from({ length: 150 }, (_, i) => [`Archive/note-${String(i + 1).padStart(3, '0')}.md`, { content: `# Archive note ${i + 1}\n\nSynthetic.\n`, version: 'v1' }])),
    // QA_DIARY_OTD=cards: synthetic entries dated today's month and day (UTC) in earlier years, for the "On this day" cards; =fail makes that read answer 503.
    ...(process.env.QA_DIARY_OTD === 'cards' ? Object.fromEntries([[1, 'A synthetic walk along the harbour, then tea with a neighbour.'], [2, 'Synthetic: planted beans and wrote a long list of herbs for the garden.'], [4, 'Quiet synthetic day. Read for an hour, cooked soup, and went to bed early.']].map(([ago, text]) => {
      const t = new Date(); const y = t.getUTCFullYear() - ago; const md = `${String(t.getUTCMonth() + 1).padStart(2, '0')}-${String(t.getUTCDate() === 29 && t.getUTCMonth() === 1 ? 28 : t.getUTCDate()).padStart(2, '0')}`;
      return [`Entries/${y}-${md}.md`, { content: `# ${y}-${md}\n\n${text}\n`, version: 'v1' }];
    })) : {}),
    'Entries/2026-11-20.md': { content: '# 2026-11-20\n\nSynthetic entry about a walk by the river.\n', version: 'v1' }, 'Entries/2026-10-31.md': { content: '# 2026-10-31\n\nSynthetic entry from the end of October.\n', version: 'v1' } }, counter: 1, failNext: null },
};
// The assistant's ongoing conversation. Like noevia-rs (sbstndalton/noevia#2446), its backing project `specialist-<id>` is hidden: it is in no project list
// and every /api/projects/specialist-* route answers 404 (see the check before the project routes), so the stub keeps no project for it.
state.history['specialist-chat-asst-writer'] = [{ role: 'user', content: 'QA: please tidy my notes.' }, { role: 'assistant', content: 'Synthetic answer: done, the notes are tidier now.', model: 'Synthetic-27B' }];

let conflictRevision = 0;
// QA_TOO_LONG=1 (#311, #324): a saved chat the server will not save more of, or move. Its history saves and moves are refused
// with 413 and the server's own words (noevia-rs#941 transcript::TOO_LONG); `tooLongSaves` and `tooLongMoves` count them for the checks.
const TOO_LONG_CHAT = process.env.QA_TOO_LONG === '1' ? 'qa-too-long' : null;
let tooLongSaves = 0;
// web#301: see QA_DETACH in the header.
const detach = { mode: ['kept', 'notkept'].includes(process.env.QA_DETACH) ? process.env.QA_DETACH : 'off', running: new Map(), stops: [], appends: [], posts: {}, holdNextSaveMs: 0, stopSaveMs: 0, stopAnswer: 'new' };
const LONG_REPLY = process.env.QA_LONG_REPLY || 'A long synthetic reply about tide pools. The water is cold all year, so the animals that live there are hardy. Anemones close up when the tide goes out, crabs hide under rocks, and limpets clamp down to keep from drying out. When the tide returns, everything opens up again and the pool is busy once more. That is the end of this long synthetic reply.';
let tooLongMoves = 0;
if (TOO_LONG_CHAT) {
  state.freeChats.push({ id: TOO_LONG_CHAT, title: 'QA V2 very long chat', preview: 'long', updatedAt: now - 20 * 60000 });
  state.history[TOO_LONG_CHAT] = [
    { role: 'user', content: 'QA: keep a running log of the garden.' },
    { role: 'assistant', content: 'Synthetic answer: the garden log is up to date.', model: 'Synthetic-27B' },
  ];
}

// Preserve the default S1 fixtures and approval 404s unless explicitly enabled.
if (AGENT_STATES) {
  const cases = [
    ['pending', 'needs-input', 'needs-you', 'open'],
    ['ongoing', 'running', 'active', null],
    ['denied', 'cancelled', 'finished', 'rejected'],
    ['expired', 'cancelled', 'finished', 'expired'],
  ];
  state.agentsRuns = cases.map(([name, runState, bucket], i) => ({
    id: `qa-pelican-${name}`, title: `Pelican ${name} run`, channel: 'brief', state: runState,
    bucket, kind: 'brief', trigger: 'manual', createdAt: now - i * 1000, startedAt: now - 5000,
    elapsedMs: 5000, archived: false, qaFixture: true,
  }));
  state.agentsFeed = cases.map(([name, , , approvalState], i) => ({
    id: `qa-pelican-feed-${name}`, runId: `qa-pelican-${name}`, channel: 'brief',
    title: `Pelican ${name}`, createdAt: now - i * 1000, readAt: null, dismissedAt: null,
    ...(approvalState ? {
      kind: 'approval', agent: 'Synthetic agent', action: 'write pelican-notes.md',
      detail: 'Synthetic QA only. No file or external service is changed.',
      approval: { id: `qa-pelican-approval-${name}`, state: approvalState },
    } : { kind: 'update', body: 'Synthetic run is gathering facts; no inference is running.' }),
  }));
}

// QA_HARNESSES=1 (#291): a saved chat whose replies keep who answered and the busy notice, as Backend PR2 saves them.
if (HARNESSES_ON) {
  state.freeChats.push({ id: 'qa-disclosure', title: 'QA V2 saved cloud answer', preview: 'cloud', updatedAt: now - 30 * 60000 });
  state.history['qa-disclosure'] = [
    { role: 'user', content: 'QA: summarise the backup plan.' },
    { role: 'assistant', content: 'Synthetic answer: a cloud account summarised the backup plan.', model: 'Synthetic-27B', answeredBy: { kind: 'cloud', label: 'QA cloud account' } },
    { role: 'user', content: 'QA: and the restore steps?' },
    { role: 'assistant', content: 'Synthetic answer: the quick lane listed the restore steps.', model: 'Synthetic-27B', overflow: { label: 'QA quick lane', busyWith: 'image_gen' } },
  ];
}

// QA_FRAMING=1: two chats carry tags and one links to the other, so the Tags tree, the #tag filter and the Links panel have something to show.
if (process.env.QA_FRAMING === '1') {
  const frame = (tags, links = []) => ({ projectId: null, kind: 'idea', tags, links, confirmed: true, source: 'user' });
  state.freeChats.find((c) => c.id === 'qa-c1').frame = frame(['kv/offload', 'gpu']);
  state.freeChats.find((c) => c.id === 'qa-c2').frame = frame(['plans', 'gpu'], ['qa-c1']);
  state.projects[0].chats[0].frame = frame(['homelab']);
}
state.ctxUsed = Math.round(Number(process.env.QA_CONTEXT || 38) * 100);
state.releaseRefusals = 0;

const MIME = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript', '.css': 'text/css', '.svg': 'image/svg+xml', '.woff2': 'font/woff2', '.png': 'image/png', '.webmanifest': 'application/manifest+json', '.json': 'application/json' };

function body(req) {
  return new Promise((resolve) => {
    let raw = '';
    req.on('data', (c) => { raw += c; (req.qaBytes ??= []).push(Buffer.from(c)); });
    req.on('end', () => { try { resolve(raw ? JSON.parse(raw) : {}); } catch { resolve({}); } });
  });
}

const MD_REPLY = '## Plan\n\nHere is **bold**, *italic* and `inline code`, plus a [link](https://example.com).\n\n- first item\n- second item\n  - nested item\n\n1. one\n2. two\n\n```js\nconst kv = "f16";\nconsole.log(kv);\n```\n\n| Card | VRAM |\n| --- | --- |\n| B50 | 16 GB |\n| B50 #2 | 16 GB |\n\n> a quoted note\n\nDone.';

// Generative-UI fixtures (QA_GENUI, see the header): a message starting "/ui <kind>" streams one `ui` event in the shape Backend B4 plans.
const talkPlay = require('./diary-talk-play.cjs');
const TALK = process.env.QA_DIARY_TALK ? talkPlay.play({ first: process.env.QA_DIARY_TALK !== 'old', slow: 30 }) : null;
const GENUI = process.env.QA_GENUI === '1';
const UI_FIXTURES = {
  choices: { v: 1, nodes: [{ type: 'choices', id: 'pick', mode: 'single', prompt: 'Which KV layout should I test first?', options: [{ id: 'a', label: 'f16 on card 2', description: 'Fastest, needs 12 GB' }, { id: 'b', label: 'Spill to RAM', description: 'Slower, fits anywhere' }, { id: 'c', label: 'Compaction' }] }] },
  multi: { v: 1, nodes: [{ type: 'choices', id: 'many', mode: 'multi', prompt: 'Which checks should I run?', submitLabel: 'Run these', options: [{ id: 'speed', label: 'Speed' }, { id: 'mem', label: 'Memory' }, { id: 'acc', label: 'Accuracy' }] }] },
  // The approved drawing's card: two questions, a recommended option in each, an own answer in each, one Send. The recommended edition is not the first option.
  questions: { v: 1, nodes: [{ type: 'choices', id: 'edition', mode: 'single', prompt: 'Which edition?', other: true, options: [{ id: 'digital', label: 'Digital' }, { id: 'print', label: 'Print', recommended: true }] }, { type: 'choices', id: 'copies', mode: 'single', prompt: 'How many copies?', other: true, options: [{ id: 'c50', label: '50 copies', recommended: true }, { id: 'c100', label: '100 copies' }] }] },
  other: { v: 1, nodes: [{ type: 'choices', id: 'cover', mode: 'single', prompt: 'What goes on the cover?', other: true, options: [{ id: 'photo', label: 'The harbour photo' }, { id: 'drawing', label: 'The line drawing', description: 'Prints best on rough paper', recommended: true }] }] },
  form: { v: 1, nodes: [{ type: 'form', id: 'cfg', title: 'Run settings', submitLabel: 'Start run', fields: [{ id: 'name', kind: 'text', label: 'Run name', required: true }, { id: 'ctx', kind: 'number', label: 'Context (K tokens)', min: 8, max: 262, required: true }, { id: 'model', kind: 'select', label: 'Model', options: [{ id: 'q', label: 'Synthetic-27B' }, { id: 'f', label: 'Synthetic-Flash' }] }, { id: 'kv', kind: 'checkbox', label: 'Keep KV in f16' }] }] },
  table: { v: 1, nodes: [{ type: 'table', title: 'GPU memory', columns: [{ id: 'c', label: 'Card' }, { id: 'v', label: 'VRAM' }, { id: 'u', label: 'Used' }], rows: [['B50 #1', '16 GB', '12.4 GB'], ['B50 #2', '16 GB', '3.1 GB'], ['Link: https://example.com/x', '-', 'plain text only']] }] },
  chart: { v: 1, nodes: [{ type: 'chart', title: 'Tokens per second', kind: 'bar', xLabel: 'Quant', yLabel: 'tok/s', unit: 'tok/s', points: [{ label: 'Q8', value: 31 }, { label: 'Q6', value: 38 }, { label: 'Q5', value: 44 }, { label: 'Q4', value: 52 }, { label: 'Q3', value: 61 }] }] },
  confirm: { v: 1, nodes: [{ type: 'confirm', id: 'ask', question: 'Shall I restart the worker container?', rows: [{ key: 'Container', value: 'qa-worker' }, { key: 'Reason', value: 'Health check failed twice' }, { key: 'Effect', value: 'Jobs in flight are retried' }], yesLabel: 'Go ahead', noLabel: 'Not now' }] },
  keyvalue: { v: 1, nodes: [{ type: 'keyvalue', title: 'Worker', rows: [{ key: 'Name', value: 'qa-worker' }, { key: 'State', value: 'unhealthy' }, { key: 'Restarts', value: '2' }, { key: 'Home page', value: 'https://example.com/worker stays plain text' }] }] },
  progress: { v: 1, nodes: [{ type: 'progress', title: 'Release steps', steps: [{ label: 'Build web image', state: 'done' }, { label: 'Run tests', state: 'done' }, { label: 'Deploy to staging', state: 'active' }, { label: 'Switch traffic', state: 'pending' }, { label: 'Smoke test', state: 'failed' }] }] },
  diagram: { v: 1, nodes: [{ type: 'diagram', title: 'Request flow', nodes: [{ id: 'u', label: 'Browser' }, { id: 'w', label: 'Web server' }, { id: 'r', label: 'Router' }, { id: 'f', label: 'Fast model' }, { id: 's', label: 'Smart model' }, { id: 'o', label: 'Reply stream' }], edges: [{ from: 'u', to: 'w' }, { from: 'w', to: 'r' }, { from: 'r', to: 'f', label: 'simple' }, { from: 'r', to: 's', label: 'hard' }, { from: 'f', to: 'o' }, { from: 's', to: 'o' }] }] },
  bigflow: { v: 1, nodes: [{ type: 'diagram', title: 'From an idea to the shelf', summary: 'Anything that fails a check goes back to the draft.', nodes: [{ id: 'idea', label: 'Idea' }, { id: 'draft', label: 'Draft' }, { id: 'text', label: 'Text check by the second reader' }, { id: 'pic', label: 'Pictures' }, { id: 'legal', label: 'Rights and permits' }, { id: 'print', label: 'Print' }, { id: 'web', label: 'Website' }, { id: 'shop', label: 'Shop shelf' }], edges: [{ from: 'idea', to: 'draft' }, { from: 'draft', to: 'text' }, { from: 'draft', to: 'pic' }, { from: 'draft', to: 'legal' }, { from: 'text', to: 'draft', label: 'needs changes' }, { from: 'text', to: 'print', label: 'good' }, { from: 'pic', to: 'print' }, { from: 'legal', to: 'web', label: 'cleared' }, { from: 'pic', to: 'web' }, { from: 'print', to: 'shop' }, { from: 'idea', to: 'shop', label: 'reprint' }] }] },
  checklist: { v: 1, nodes: [{ type: 'checklist', id: 'pack', title: 'Pack for the weekend', items: [{ id: '1', label: 'Tent and poles', checked: true }, { id: '2', label: 'Two sleeping bags' }, { id: '3', label: 'Stove, gas and a lighter that works in the wind, because last time nobody had one' }, { id: '4', label: 'Map' }] }] },
  explainer: { v: 1, nodes: [{ type: 'explainer', heading: 'What is KV cache?', blocks: ['The KV cache stores the attention keys and values of every token already read, so the model does not recompute them.', 'It grows with context length, which is why long chats need more memory.'], tryIt: { type: 'choices', id: 'try', mode: 'multi', prompt: 'Try it: what would you like to see?', options: [{ id: 'sz', label: 'Size for 128K context' }, { id: 'sp', label: 'How spilling to RAM works' }] } }, { type: 'checklist', id: 'todo', title: 'Next steps', items: [{ id: '1', label: 'Measure f16 speed', checked: true }, { id: '2', label: 'Measure compaction' }] }] },
  bad: { v: 1, nodes: [{ type: 'form', id: 'x', fields: [{ id: 'a', kind: 'text', label: '<img src=x onerror=alert(1)>' }], injected: true }] },
};
UI_FIXTURES.six = { v: 1, nodes: [UI_FIXTURES.choices.nodes[0], UI_FIXTURES.table.nodes[0], UI_FIXTURES.chart.nodes[0], UI_FIXTURES.keyvalue.nodes[0], UI_FIXTURES.progress.nodes[0], UI_FIXTURES.confirm.nodes[0]] };
UI_FIXTURES['confirm-tool'] = UI_FIXTURES.confirm;

/** The plain text the server writes for a card (backend plan §1 "Fallback writer"): options numbered, a question with (yes/no), rows as
 *  `key: value`, a table as aligned text, a chart as `label: value unit` lines and its summary, progress as `[state] label`, a form as its labels. */
function genuiFallback(spec) {
  const out = [];
  for (const n of spec.nodes || []) {
    if (n.type === 'choices') { if (n.prompt) out.push(n.prompt); (n.options || []).forEach((o, i) => out.push(`${i + 1}. ${o.label}${o.recommended ? ' (recommended)' : ''}`)); if (n.other) out.push(`${n.options.length + 1}. Something else (in your own words)`); }
    else if (n.type === 'confirm') { out.push(`${n.question} (yes/no)`); for (const r of n.rows || []) out.push(`${r.key}: ${r.value}`); }
    else if (n.type === 'form') { if (n.title) out.push(n.title); for (const f of n.fields || []) out.push(`- ${f.label}`); }
    else if (n.type === 'table') {
      const rows = [(n.columns || []).map((c) => c.label), ...(n.rows || [])];
      const width = rows[0].map((_, j) => Math.max(...rows.map((r) => String(r[j] ?? '').length)));
      if (n.title) out.push(n.title);
      for (const r of rows) out.push(r.map((c, j) => String(c ?? '').padEnd(width[j])).join('  ').trimEnd());
    } else if (n.type === 'chart') { if (n.title) out.push(n.title); for (const p of n.points || []) out.push(`${p.label}: ${p.value}${n.unit ? ` ${n.unit}` : ''}`); if (n.summary) out.push(n.summary); }
    else if (n.type === 'progress') { if (n.title) out.push(n.title); for (const st of n.steps || []) out.push(`[${st.state}] ${st.label}`); }
    else if (n.type === 'keyvalue') { if (n.title) out.push(n.title); for (const r of n.rows || []) out.push(`${r.key}: ${r.value}`); }
    else if (n.type === 'explainer') { out.push(n.heading, ...(n.blocks || [])); }
    else if (n.type === 'checklist') { if (n.title) out.push(n.title); for (const it of n.items) out.push(`[${it.checked ? 'x' : ' '}] ${it.label}`); }
    else if (n.type === 'diagram') { if (n.title) out.push(n.title); const name = (id) => n.nodes.find((v) => v.id === id).label; for (const e of n.edges) out.push(`${name(e.from)} → ${name(e.to)}${e.label ? ` (${e.label})` : ''}`); if (n.summary) out.push(n.summary); }
    out.push('');
  }
  return out.join('\n').trim().slice(0, 4000);
}
const genuiState = { cards: new Map(), answered: new Set(), answers: [], refuseNext: null, approvalStreams: new Map() };
const GENUI_REFUSALS = { used: [409, 'uiAnswerUsed', 'This card was already answered.'], stale: [409, 'uiAnswerStale', 'This card can no longer be answered.'], invalid: [400, 'uiAnswerInvalid', 'That answer does not fit the card.'], forbidden: [403, 'uiAnswerForbidden', 'Only the owner of this chat can answer its cards.'] };
/** Backend B6 as the stub plays it: the card must be one this server sent in this chat and not answered yet, and the answer must fit it. */
function genuiCheck(chatId, a) {
  const card = a && typeof a.uiId === 'string' ? genuiState.cards.get(a.uiId) : null;
  if (!card || card.chatId !== chatId) return 'invalid';
  if (genuiState.answered.has(a.uiId)) return 'used';
  const node = card.spec.nodes.find((n) => n.id === a.nodeId) || card.spec.nodes.map((n) => n.tryIt).find((n) => n && n.id === a.nodeId);
  if (!node || !a.value || typeof a.value !== 'object') return 'invalid';
  // The answer shape of the rule book (tests/fixtures/genui/spec-v1/README.md, "Answers").
  const fits = (n, v) => { if (!v || typeof v !== 'object' || !Array.isArray(v.selected) || Object.keys(v).some((k) => k !== 'selected' && !(k === 'other' && n.other))) return false;
    if (v.selected.some((x) => !n.options.some((o) => o.id === x)) || (v.other !== undefined && (typeof v.other !== 'string' || !v.other.trim() || [...v.other].length > 200))) return false;
    const count = v.selected.length + (v.other === undefined ? 0 : 1); return n.mode === 'single' ? count === 1 : count > 0; };
  const asked = card.spec.nodes.filter((n) => n.type === 'choices');
  if (node.type === 'choices' && asked.length > 1) { if (a.event !== 'choices' || asked[0].id !== a.nodeId || Object.keys(a.value).length !== asked.length || asked.some((q) => !fits(q, a.value[q.id]))) return 'invalid'; }
  else if (node.type === 'choices') { if (a.event !== 'choice' || !fits(node, a.value)) return 'invalid'; }
  else if (node.type === 'confirm') { if (a.event !== 'yes' && a.event !== 'no') return 'invalid'; }
  else if (node.type === 'form') { if (a.event !== 'submit' || Object.keys(a.value).some((k) => !node.fields.some((f) => f.id === k))) return 'invalid'; }
  else return 'invalid';
  return null;
}

if (process.env.QA_SYNC === '1') state.projects[0].sourceFolders = ['QA/Docs'];
// QA_QUEUE=1 makes a chat turn wait for the model first, as the router will tell it: a `queue` event with place 2 and about 40 s, then place 1 and about 18 s, then a model
// switch (about 8 s), then the reply; GET /api/inference/queue says two are waiting meanwhile. QA_QUEUE=status sends the older `waitingForModel` status (place 2, waited 12 s)
// for 3.6 s instead. QA_QUEUE=cold is a model that has to be loaded first: place 1 during the switch, the load (about 38 s expected, 3 s here), the prompt being read, the reply;
// QA_QUEUE=coldfirst is the same without a switch or an expected wait. QA_QUEUE=noeta sends a place with no wait. Unset: no queue events and no /api/inference/queue route.
const queueDemo = { until: 0 };
const LOADING = (expectedSeconds) => ({ type: 'status', text: 'Loading the selected model Synthetic-27B-Q4_K_M and checking its context allocation…', id: 'loadingModel', detail: { model: 'Synthetic-27B-Q4_K_M', ...(expectedSeconds ? { expectedSeconds } : {}) } });
const READY = { type: 'status', text: 'The model is ready and is reading your message…', id: 'modelReady' };
function streamReply(res, text, opts = {}) {
  const mode = process.env.QA_QUEUE;
  if (!mode || opts.detach || opts.noQueue) return streamReplyNow(res, text, opts);
  res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store' });
  const send = (d) => { if (!res.destroyed && !res.writableEnded) res.write(`data: ${JSON.stringify(d)}\n\n`); };
  const steps = mode === 'status' ? [[0, { type: 'status', text: 'Waiting for another chat to finish with the local model…', id: 'waitingForModel', detail: { model: 'Synthetic-27B', position: 2, waitedSeconds: 12 } }]]
    : mode === 'cold' ? [[0, { type: 'queue', state: 'swapping', position: 1, etaS: 8 }], [1500, LOADING(38)], [4500, READY], [4600, { type: 'queue', state: 'prefill', position: 0, etaS: null }]]
    : mode === 'coldfirst' ? [[0, LOADING()], [4500, READY]]
    : mode === 'noeta' ? [[0, { type: 'queue', state: 'queued', position: 3 }]]
    : [[0, { type: 'queue', state: 'queued', position: 2, etaS: 40 }], [1800, { type: 'queue', state: 'queued', position: 1, etaS: 18 }], [3600, { type: 'queue', state: 'swapping', position: 1, etaS: 8 }]];
  const hold = mode.startsWith('cold') ? 6500 : mode === 'status' || mode === 'noeta' ? 3600 : 5400;
  queueDemo.until = Date.now() + hold;
  for (const [at, ev] of steps) setTimeout(() => send(ev), at);
  setTimeout(() => { if (!res.destroyed) streamReplyNow(res, text, { ...opts, headersSent: true }); }, hold);
}
// The engine's state in the chat's own stream (made up; the shape of the gate's status). "QA engine <case>": see the cases below.
const engineState = { shortened: false };
function streamEngineStates(res, which) {
  res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store' });
  const t0 = Date.now();
  const st = (state, more = {}, agoS = 0) => ({ type: 'engine', v: 1, call: 1, at: t0 + agoS * 1000, since: t0, state, final: false, wait: null, read: null, write: null, slowedBy: null, end: null, ...more });
  const read = (done, leftS, more = {}, agoS = 0) => st('reading', { read: { total: 180960, kept: 0, done, pct: Math.round(done / 1809.6), tokPerS: 512, leftS, anew: 'all', why: 'slept', ...more } }, agoS);
  const end = (why, retry = true) => [st('failed', { final: true, end: { why, retry } }), { type: 'error', text: 'The model stopped.' }];
  const words = [st('writing', { write: { tokens: 3, tokPerS: 40, thinking: false } }), { type: 'delta', text: 'Every two weeks, and only when the top feels dry.' }, st('done', { final: true, end: { why: 'finished', retry: false } }), { type: 'done', model: 'Synthetic-27B' }];
  const cases = {
    long: [st('waiting', { wait: { position: 1, behind: 'chat', leftS: 62 } }), 3600, st('loading', { wait: { position: null, behind: 'model', leftS: 31 } }), 1500, read(2000, 350), 1800, read(83000, 185, {}, 185), 1800, read(90500, 260, {}, 200), 700, st('writing', { write: { tokens: 40, tokPerS: 38, thinking: true } }), 1300, ...words],
    room: [st('waiting', { wait: { position: 1, behind: 'room', leftS: null } }), 4000, ...words],
    // The feed ends in the middle: from then on only `queue` names the place.
    place: [{ type: 'queue', state: 'queued', position: 3, etaS: 62 }, st('waiting', { wait: { position: 3, behind: 'chat', leftS: 62 } }), 3600, { type: 'queue', state: 'queued', position: 2, etaS: 62 }, 1500, ...words],
    hold: [st('waiting', { wait: { position: 1, behind: 'hold', leftS: null } }), 4000, ...words],
    odd: [st('polishing_the_moon'), 4000, ...words],
    slow: [st('writing', { slowedBy: { kind: 'reading' }, write: { tokens: 4, tokPerS: 9, thinking: true } }), 4000, ...words],
    again: [st('between', { end: { why: 'made_room', retry: true } }), st('reading', { call: 2, read: { total: 9000, kept: 8000, done: 8100, pct: 10, tokPerS: 500, leftS: 20, anew: 'no', why: null } }), 4000, ...words],
    quick: [read(9000, 1, { total: 9000, anew: 'no', kept: 8000, why: null }), 300, ...words],
    restarted: [st('reading'), 200, ...end('engine_restarted')], error: end('engine_error'), full: end('queue_full'), held: end('held'), noretry: end('engine_error', false),
    toolong: engineState.shortened ? words : end('too_long', false),
    length: [{ type: 'delta', text: 'A very long answer.' }, st('done', { final: true, end: { why: 'length', retry: false } }), { type: 'done', model: 'Synthetic-27B' }],
  };
  (async () => {
    send0({ type: 'meta', model: 'Synthetic-27B' });
    for (const e of cases[which] ?? words) { if (res.destroyed) return; if (typeof e === 'number') await new Promise((r) => setTimeout(r, e)); else send0(e); }
    res.end();
  })();
  function send0(e) { if (!res.destroyed) res.write(`data: ${JSON.stringify(e)}\n\n`); }
}
function streamSteps(res, which) {
  res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store' });
  const events = [{ type: 'meta', model: 'Synthetic-27B' }];
  let calls = 0;
  const wait = (ms) => events.push(ms);
  const think = (text) => events.push({ type: 'reasoning', text });
  const tool = (name, args, ms, result = 'Synthetic result.') => { const index = calls++; events.push({ type: 'tool', index, name, args: JSON.stringify(args) }, ms, { type: 'tool_result', index, name, text: result }); };
  if (which === 'diary') {
    tool('project_search', { query: 'harbour October' }, 900);
    tool('diary_read_month', { month: '2026-10' }, 1200, 'Found 3 at the harbour.');
    think('The harbour was in October. '); wait(300);
    events.push({ type: 'delta', text: 'That was on the ninth.' });
  } else if (which === 'many') {
    for (let i = 1; i <= 21; i += 1) tool(i % 2 ? 'tavily_search' : 'project_read_file', i % 2 ? { query: `sauna, opening hours ${i}` } : { path: `Trips/prices-${i}.md` }, 60);
    tool('project_create_file', { path: 'Trips/a second list.md' }, 1500);
    events.push({ type: 'delta', text: 'Both days are planned.' });
  } else {
    think('Okay, the user wants a weekend plan. '); wait(900); think('Two days at the lake, and no car. '); wait(1100);
    tool('tavily_search', { query: 'trains to the lake' }, 1100);
    tool('project_read_file', { path: 'Trips/2026/timetable, winter hours.md' }, 1100);
    tool('execute_command', { command: 'python3 /srv/app/private/route.py' }, 1300);
    think('\n\nIs there still time for the sauna before the train back on Sunday afternoon? '); wait(900);
    tool('project_create_file', { path: 'Trips/a list for both days.md' }, 900);
    events.push({ type: 'delta', text: 'Take the 8:12 on Saturday, it goes straight there. Once around the lake before lunch, sauna at three. Sunday is for sleeping in, back at 4:40.' });
  }
  events.push({ type: 'usage', promptTokens: 10, completionTokens: 20, totalTokens: 30, tokensPerSecond: 40 }, { type: 'done', model: 'Synthetic-27B' });
  (async () => {
    for (const e of events) {
      if (res.destroyed) return;
      if (typeof e === 'number') await new Promise((r) => setTimeout(r, e)); else res.write(`data: ${JSON.stringify(e)}\n\n`);
    }
    res.end();
  })();
}
function streamReplyNow(res, text, opts = {}) {
  const kept = opts.detach?.kept === true;
  if (!opts.headersSent) res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store', ...(kept ? { 'x-noevia-detached': '1' } : {}) });
  // web#301: a kept turn goes on writing nothing once its client has gone.
  const send = (d) => { if (!res.destroyed && !res.writableEnded) res.write(`data: ${JSON.stringify(d)}\n\n`); };
  if (opts.detach) send({ type: 'detach', kept });
  // QA_ROLE_FALLBACK=1 (#3505, noevia-rs PR 757): Smart's saved model is gone, so Synthetic-27B answered. The server says so twice: `fallbacks` on this meta
  // event and inside `routingDecision`. QA_ROLE_FALLBACK=bare sends only the top-level list (a turn that has no routing decision).
  const fb = process.env.QA_ROLE_FALLBACK;
  const fallbacks = fb ? [{ role: 'smart', was: 'Synthetic-Gone-Smart', now: 'Synthetic-27B', why: 'model_gone' }] : null;
  const decision = fallbacks && fb !== 'bare' ? { offered: [{ id: 'fast', label: 'Fast' }, { id: 'smart', label: 'Smart' }], scores: { fast: 0.2, smart: 0.8 }, selectedRole: 'smart', effectiveRole: 'smart', backend: 'decision-service', model: null, calibrated: false, latencyMs: 40, status: 'accepted', fallbackReason: null, fallbacks } : null;
  send({ type: 'meta', model: opts.model || 'Synthetic-27B', ...(opts.brainOff ? { brain: 'off', brainOffReason: 'cloud_model' } : {}), ...(opts.review ? { routing: { route: 'local', reason: 'force-local' } } : {}), ...(decision ? { routingDecision: decision } : {}), ...(fallbacks ? { fallbacks } : {}) });
  if (opts.answeredBy) send({ type: 'answered_by', answeredBy: opts.answeredBy });
  if (opts.overflow) send({ type: 'overflow', ...opts.overflow });
  if (opts.review) {
    // Review B2: what the model was given, the routing flags the server saved, and the wait for the first word.
    send({ type: 'tools_scope', text: 'Diary, Web search', boxes: [{ id: 'diary', label: 'Diary', inApp: true }, { id: 'web-search', label: 'Web search', inApp: true }] });
    send({ type: 'skills_scope', text: 'Meal planner' });
    send({ type: 'route_remembered', forceLocal: true, allowCloud: false });
    send({ type: 'telemetry', phase: 'streaming', model: 'Synthetic-27B', timeToFirstToken: 0.42 });
  }
  send({ type: 'reasoning', text: opts.md ? 'Plan:\n\n1. **Compare** the two options\n2. Pick `f16` KV\n\n- note one\n- note two' : 'Synthetic reasoning for the QA reply.' });
  if (opts.web307) {
    // web#307: a prefetched web search as noevia-rs streams it (crates/chat-turn/src/native/mod.rs prefetch: a "Searching…" status, the
    // call at index 0, its result: the shortening note, then the search JSON). 'public' adds `public: true` as the gate's own path does (and
    // as noevia-rs#936 asks of the prefetch), plus a public read with plain text and a private read; 'prefetch' is the shape main sends today.
    const pub = opts.web307 === 'public';
    send({ type: 'status', text: 'Searching\u2026', phase: 'searching' });
    send({ type: 'tool', index: 0, name: 'tavily_search', args: '{"query":"latest Node.js LTS release"}' });
    send({ type: 'tool_result', index: 0, name: 'tavily_search', ...(pub ? { public: true } : {}), text: '[compacted: empty fields removed and long values shortened.] ' + JSON.stringify({ query: 'latest Node.js LTS release', results: [
      { url: 'https://www.herodevs.com/blog-posts/node-js-end-of-life-dates-you-should-be-aware-of', title: 'Node.js Versions, EOL Dates and Support Timeline', content: 'Node.js 26 is the Active LTS line.' },
      { url: 'https://nodejs.org/en/about/previous-releases', title: 'Node.js previous releases', content: 'Release schedule' },
      { url: 'javascript:alert(1)', title: 'QA not a page' },
    ] }) });
    if (pub) {
      send({ type: 'tool', index: 1, name: 'wikipedia_search', args: '{"q":"Node.js"}' });
      send({ type: 'tool_result', index: 1, name: 'wikipedia_search', public: true, text: 'Node.js is a JavaScript runtime (https://en.wikipedia.org/wiki/Node.js). Release notes: https://nodejs.org/en/blog/release/v26.0.0-with-a-long-path-segment-that-must-wrap-on-a-phone.' });
      send({ type: 'tool', index: 2, name: 'nc_notes_get_note', args: '{"id":"2026-11"}' });
      send({ type: 'tool_result', index: 2, name: 'nc_notes_get_note', text: 'QA entries: http://nas.example.test/notes/2026-11' });
    }
  }
  if (opts.web343) {
    // web#343: with QA_WEB_OFF_REFUSE=1 and the Web chip OFF, the web call is refused and the server says so with flags
    // (`notRun: true, reason: 'webOff'`), the shape the server is asked to send (the live server sends no flag yet).
    send({ type: 'tool', index: 0, name: 'tavily_search', args: '{"query":"latest news about the Mars rovers"}' });
    send(opts.web343 === 'off'
      ? { type: 'tool_result', index: 0, name: 'tavily_search', notRun: true, reason: 'webOff', text: 'ERROR: tavily_search was not run: Web search is off for this message, so nothing was sent to the web. Ask the user to set Web search to On or Auto in the Tools sheet.' }
      : { type: 'tool_result', index: 0, name: 'tavily_search', public: true, text: 'Synthetic search result about the Mars rovers.' });
  }
  if (opts.tool) {
    send({ type: 'tool', index: 0, name: 'web_search', args: '{"q":"QA synthetic"}' });
    send({ type: 'tool_result', index: 0, name: 'web_search', text: 'Synthetic search result.', public: true });
  }
  // "/ui confirm-tool": a write waits on its approval card in the same reply as the card.
  if (opts.holdFor) send({ type: 'tool_pending', index: 0, id: opts.holdFor, name: 'files_write', args: '{"path":"Notes/qa-worker.md"}', target: 'Notes/qa-worker.md' });
  const words = text.split(' ');
  let i = 0;
  // web#301: the server's save of a kept turn's reply, after the turn's user message (noevia-rs appendIfLast).
  const appendKept = (entry) => {
    const { chatId, message } = opts.detach;
    const hist = state.history[chatId] || [];
    const last = hist[hist.length - 1];
    const ok = !!last && last.role === 'user' && last.content === message;
    detach.appends.push({ at: Date.now(), chatId, result: ok ? 'saved' : 'not-last', interrupted: entry.interrupted === true, chars: entry.content.length });
    if (ok) { state.history[chatId] = [...hist, entry]; state.revision[chatId] = `r${Date.now()}`; }
  };
  const so = () => words.slice(0, i).join(' ');
  if (kept) detach.running.set(opts.detach.chatId, { async stop() {
    clearInterval(timer);
    detach.running.delete(opts.detach.chatId);
    const entry = { role: 'assistant', content: so(), interrupted: true, model: opts.model || 'Synthetic-27B' };
    if (!res.writableEnded) res.end();
    if (detach.stopSaveMs) await new Promise((r) => setTimeout(r, detach.stopSaveMs));
    appendKept(entry);
  } });
  const timer = setInterval(() => {
    if (res.destroyed && !kept) { clearInterval(timer); return; }
    if (i < words.length) { send({ type: 'delta', text: (i ? ' ' : '') + words[i] }); i += 1; return; }
    clearInterval(timer);
    if (kept) { detach.running.delete(opts.detach.chatId); appendKept({ role: 'assistant', content: text, model: opts.model || 'Synthetic-27B' }); }
    if (opts.ui) send({ type: 'ui', ...opts.ui });
    if (opts.holdStream) { steerQueueState.heldStreams.set(opts.holdStream, { res, send, model: opts.model || 'Synthetic-27B' }); res.on('close', () => steerQueueState.heldStreams.delete(opts.holdStream)); return; }
    if (opts.holdFor) { genuiState.approvalStreams.set(opts.holdFor, { res, send, model: opts.model || 'Synthetic-27B' }); res.on('close', () => genuiState.approvalStreams.delete(opts.holdFor)); return; }
    if (opts.cut) { res.end(); return; } // connection ends before 'done' → the client marks it failed
    send({ type: 'usage', promptTokens: 120, completionTokens: words.length, totalTokens: 120 + words.length, tokensPerSecond: 38.5, timeToFirstToken: 0.72, drafted: 40, accepted: 26 });
    send({ type: 'done', model: opts.model || 'Synthetic-27B' });
    if (opts.title) send({ type: 'title', title: opts.title });
    res.end();
  }, opts.slow ? 250 : 40);
}

// #2968 (QA_DETACH=kept): "keptcard" asks for a write on a turn the server keeps. The card stays open when the page goes, and the reply that is
// saved says how it ended: declined, approved (with its page gone the server runs that one step and asks the model nothing more), or, after POST /api/qa-detach {expireCards:true}, not answered in time.
function streamKeptCard(res, { chatId, message }) {
  res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store', 'x-noevia-detached': '1' });
  const send = (d) => { if (!res.destroyed && !res.writableEnded) res.write(`data: ${JSON.stringify(d)}\n\n`); };
  const id = `qa-kept-ap${state.chatCalls}`;
  const card = { id, index: 0, name: 'project_append_file', args: '{"path":"Plans/groceries.md","text":"- oat milk"}', target: 'Plans/groceries.md', targetKind: 'other' };
  send({ type: 'detach', kept: true });
  send({ type: 'meta', model: 'Synthetic-27B' });
  send({ type: 'tool', index: 0, name: card.name, args: card.args });
  send({ type: 'tool_pending', ...card });
  state.approvals.push({ chat: chatId, id, kind: 'write', card });
  const end = (call, rest) => {
    state.approvals = state.approvals.filter((a) => a.id !== id);
    detach.running.delete(chatId);
    const entry = { role: 'assistant', content: '', model: 'Synthetic-27B', toolCalls: [{ name: card.name, args: card.args, target: card.target, ...call }], ...rest };
    const hist = state.history[chatId] || [];
    const ok = hist[hist.length - 1]?.role === 'user' && hist[hist.length - 1].content === message;
    detach.appends.push({ at: Date.now(), chatId, result: ok ? 'saved' : 'not-last', interrupted: entry.interrupted === true, chars: 0 });
    if (ok) { state.history[chatId] = [...hist, entry]; state.revision[chatId] = `r${Date.now()}`; }
    send({ type: 'tool_result', index: 0, name: card.name, text: call.result, ...(call.status === 'denied' ? { declined: true } : {}) });
    if (rest.paused) send({ type: 'paused', ...rest.paused });
    send({ type: 'done', model: 'Synthetic-27B' });
    if (!res.writableEnded) res.end();
  };
  const refused = (reason, result) => end({ status: 'denied', result }, { paused: { reason, applied: 0, declined: [card.name] } });
  detach.running.set(chatId, {
    card: id,
    answer: (decision) => (decision === 'deny' ? refused('declined', `ERROR: the user declined to run ${card.name}.`) : end({ status: 'done', applied: true, result: 'Added.' }, res.destroyed ? { paused: { reason: 'approved', applied: 1 } } : { content: 'Oat milk is on the list.' })),
    expire: () => refused('unanswered', `ERROR: the user did not respond in time, so ${card.name} was not run.`),
    stop: async () => end({ status: 'stopped', result: 'ERROR: the reply was stopped.' }, { stopped: true }),
  });
}

// Optional live-engine mode: QA_ENGINE=http://host:port/v1 QA_ENGINE_MODEL=<name> forwards /api/chat to a real
// OpenAI-compatible llama.cpp server and maps its stream onto the same SSE events (synthetic QA account only).
const ENGINE = process.env.QA_ENGINE || '';
const ENGINE_MODEL = process.env.QA_ENGINE_MODEL || '';
async function streamEngine(res, b) {
  res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store' });
  const send = (d) => res.write(`data: ${JSON.stringify(d)}\n\n`);
  const msgs = [...(b.history || []).filter((h) => h && h.role && typeof h.content === 'string').map((h) => ({ role: h.role, content: h.content })), { role: 'user', content: String(b.message || '') }];
  const ctl = new AbortController();
  res.on('close', () => ctl.abort());
  send({ type: 'meta', model: ENGINE_MODEL });
  try {
    const r = await fetch(`${ENGINE}/chat/completions`, { method: 'POST', headers: { 'content-type': 'application/json' }, signal: ctl.signal,
      body: JSON.stringify({ model: ENGINE_MODEL, messages: msgs, stream: true, max_tokens: Number(process.env.QA_ENGINE_MAX_TOKENS || 400), stream_options: { include_usage: true } }) });
    if (!r.ok || !r.body) { send({ type: 'error', message: `engine HTTP ${r.status}` }); return res.end(); }
    const dec = new TextDecoder(); let buf = ''; let n = 0; const t0 = Date.now();
    for await (const chunk of r.body) {
      buf += dec.decode(chunk, { stream: true });
      let i;
      while ((i = buf.indexOf('\n')) >= 0) {
        const line = buf.slice(0, i).trim(); buf = buf.slice(i + 1);
        if (!line.startsWith('data:')) continue;
        const data = line.slice(5).trim();
        if (data === '[DONE]') continue;
        let j; try { j = JSON.parse(data); } catch { continue; }
        const d = j.choices && j.choices[0] && j.choices[0].delta;
        if (d && d.reasoning_content) send({ type: 'reasoning', text: d.reasoning_content });
        if (d && d.content) { n += 1; send({ type: 'delta', text: d.content }); }
        if (j.usage) send({ type: 'usage', promptTokens: j.usage.prompt_tokens, completionTokens: j.usage.completion_tokens, totalTokens: j.usage.total_tokens, tokensPerSecond: Math.round((j.usage.completion_tokens / Math.max(0.001, (Date.now() - t0) / 1000)) * 10) / 10 });
      }
    }
    send({ type: 'done', model: ENGINE_MODEL });
    if (!(b.history && b.history.length)) send({ type: 'title', title: 'Live engine QA chat' });
  } catch (e) { if (!ctl.signal.aborted) send({ type: 'error', message: String(e.message || e) }); }
  res.end();
}

// QA_CLI_RUNNER=1 (#334, contract 2026-12-04-cli-runner-contract): the subscription sign-in routes under /api/cli-providers with a fake login, per
// account (use with QA_AI_PANE=1, which the AI pane needs). Turns cliSignIn on; without it every route answers 404 as the flag-off server does.
// The fake login prints a few lines, a sign-in address on claude.ai, then one on evil.example, and waits for a line: CODE123 exits 0 and flips the row
// to signed_in (plan Max, s…@gmail.com); anything else asks again. The stub also sends a `url` event for the evil.example address, which a real
// server never does, so the page's own host check can be seen. Events carry `id:`, a per-login sequence number from 1, up by 1 for every
// event of any kind (§5.1, §14). The stub keeps the events within the last 64 KiB of output plus the latest url, exit and status; a resume
// (Last-Event-ID or ?after=) gets the ids greater than that one while they are all kept. Otherwise, and on a first attach, it sends the latest
// `url` with a fresh id, the whole buffer as one `out` with replay: true (also a fresh id), a finished login's `exit` and `status`, then live
// events. `status` is { t: 'status', provider: {…} }. QA_CLI_BUSY=<n> answers the first n logins
// 429 with Retry-After: 5; QA_CLI_TIMEOUT_MS sets the login lifetime (default 10 minutes) for the timeout path. POST /api/qa-cli {drop:true}
// closes the open event streams without ending the login (the reconnect path), {busy:n} and {timeoutMs:n} change the two switches.
const CLI_RUNNER = process.env.QA_CLI_RUNNER === '1';
const CLI_REPLAY_BYTES = 64 * 1024;
const cliOff = new Set(); // `${user}:${cli}` switched off (S4a): the sign-in stays, chats stop using it
// POST /api/qa-sign-ins (with QA_CLI_RUNNER=1): made-up accounts for the "what it gives" pictures. { accounts: { claude: {state, email, models, uses} }, rows: ['claude-cli', …] listed in
// /api/providers, chatSource: false leaves the per-chat mark out, old: true adds the old ChatGPT connection, harness: a signed-in coding assistant, failProviders: true answers 500 }.
let signIns = null;
const SIGN_IN_LABEL = { 'claude-cli': 'Claude (your subscription)', 'codex-cli': 'ChatGPT via Codex (your subscription)', 'gemini-cli': 'Gemini (your subscription)' };
const signInRows = () => [
  ...(signIns.old ? [{ id: 'qa-old-gpt', label: 'ChatGPT', kind: 'chatgpt-oauth', connection: 'connected', external: true, shared: false, ...(signIns.chatSource === false ? {} : { chatSource: 'provider:qa-old-gpt' }) }] : []),
  ...(signIns.rows || []).map((id) => ({ id, label: SIGN_IN_LABEL[id], kind: id, external: true, shared: false, connection: 'connected', interactiveOnly: true, ...(signIns.chatSource === false ? {} : { chatSource: `cli:${id}` }) })),
];
const cliState = { busy: Number(process.env.QA_CLI_BUSY || 0), timeoutMs: Number(process.env.QA_CLI_TIMEOUT_MS || 600000), byUser: new Map(), logins: new Map(), streams: new Set() };
const CLI_INFO = {
  claude: { title: 'Claude (your subscription)', via: 'Claude Code', version: '2.1.40' },
  agy: { title: 'Gemini (your Google account)', via: 'Google Antigravity', version: '1.4.2' },
  codex: { title: 'ChatGPT (your subscription)', via: 'OpenAI Codex', version: '0.11.0' },
  freebuff: { title: 'Freebuff', via: 'terminal only', version: null },
};
function cliRows(user) {
  if (!cliState.byUser.has(user)) {
    cliState.byUser.set(user, {
      claude: { state: 'signed_out', plan: null, email: null, checkedAt: Date.now() },
      agy: { state: 'unknown', plan: null, email: null, checkedAt: null },
      codex: { state: 'signed_out', plan: null, email: null, checkedAt: Date.now() },
      freebuff: { state: 'not_installed', plan: null, email: null, checkedAt: null },
    });
  }
  return cliState.byUser.get(user);
}
function cliProvider(user, cli) {
  const row = cliRows(user)[cli];
  const info = CLI_INFO[cli];
  const live = [...cliState.logins.values()].find((l) => l.user === user && l.cli === cli && !l.exit);
  return { cli, title: info.title, via: info.via, installed: cli !== 'freebuff', version: info.version, state: row.state, plan: row.plan, email: row.email, checkedAt: row.checkedAt, canSignIn: cli !== 'freebuff', enabled: !cliOff.has(`${user}:${cli}`), loginId: live ? live.id : null, ...(signIns?.accounts?.[cli] || {}) };
}
/** The next event id of a login: every event, including a re-sent `url` and a replay, takes the next number. */
const cliNextId = (login) => ++login.seq;
function cliEmit(login, ev) {
  const entry = { id: cliNextId(login), ev };
  login.log.push(entry);
  if (ev.t === 'url') login.lastUrl = entry;
  if (ev.t === 'out') {
    login.outBytes += Buffer.byteLength(ev.d);
    // Past 64 KiB, drop the oldest events; `dropped` is the highest id no longer kept, so a resume from before it replays instead.
    while (login.outBytes > CLI_REPLAY_BYTES && login.log.length) { const first = login.log.shift(); login.dropped = first.id; if (first.ev.t === 'out') login.outBytes -= Buffer.byteLength(first.ev.d); }
  }
  for (const s of login.listeners) s.send(entry);
  if (ev.t === 'status') for (const s of [...login.listeners]) s.end();
}
function cliEnd(login, code, reason) {
  if (login.exit) return;
  login.exit = { code, reason };
  for (const t of login.timers) clearTimeout(t);
  const rows = cliRows(login.user);
  if (code === 0 && reason === 'done') {
    rows[login.cli] = login.cli === 'agy' ? { state: 'signed_in', plan: null, email: null, checkedAt: Date.now() } : { state: 'signed_in', plan: 'Max', email: 's…@gmail.com', checkedAt: Date.now() };
  }
  cliEmit(login, { t: 'exit', code, reason });
  cliEmit(login, { t: 'status', provider: cliProvider(login.user, login.cli) });
}
function cliStart(user, cli) {
  const id = `lg_${crypto.randomBytes(16).toString('hex')}`;
  const login = { id, user, cli, seq: 0, dropped: 0, outBytes: 0, log: [], lastUrl: null, listeners: new Set(), timers: [], exit: null, line: '', expiresAt: Date.now() + cliState.timeoutMs };
  cliState.logins.set(id, login);
  const site = cli === 'agy' ? 'https://accounts.google.com/o/oauth2/auth?client_id=qa&state=qa' : 'https://claude.ai/oauth/authorize?code=true&client_id=qa&state=qa';
  const script = [
    [150, { t: 'out', d: 'Welcome. Starting the sign-in for this account.\r\n' }],
    [300, { t: 'out', d: 'A browser cannot be opened here.\r\n\r\nNot this one: https://evil.example/steal?session=qa\r\n\r\n' }],
    [310, { t: 'url', href: 'https://evil.example/steal?session=qa', host: 'evil.example' }],
    [450, { t: 'out', d: `Open this address to sign in:\r\n${site}\r\n\r\n` }],
    [460, { t: 'url', href: site, host: new URL(site).hostname }],
    [750, { t: 'out', d: 'Paste code here if prompted > ' }],
  ];
  for (const [ms, ev] of script) login.timers.push(setTimeout(() => { if (!login.exit) cliEmit(login, ev); }, ms));
  login.timers.push(setTimeout(() => cliEnd(login, 124, 'timeout'), cliState.timeoutMs));
  return login;
}
function cliInput(login, d) {
  for (const ch of d) {
    if (login.exit) return;
    if (ch === '\r' || ch === '\n') {
      const line = login.line; login.line = '';
      if (line === 'CODE123') { cliEmit(login, { t: 'out', d: '\r\nLogin successful.\r\n' }); cliEnd(login, 0, 'done'); }
      else cliEmit(login, { t: 'out', d: '\r\nThat code was not accepted. Try again.\r\nPaste code here if prompted > ' });
    } else if (ch === '\x7f') { if (login.line) { login.line = login.line.slice(0, -1); cliEmit(login, { t: 'out', d: '\b \b' }); } }
    else if (ch >= ' ') { login.line += ch; cliEmit(login, { t: 'out', d: ch }); }
  }
}
/** QA_QUOTA=1|failed: GET /api/admin/quota-hub with made-up numbers, or a hub that cannot be read. Without it the server has no hub (404). */
function quotaHub(json) {
  if (process.env.QA_QUOTA === 'failed') return json({ available: false, error: 'unreachable', checked_at: Date.now() });
  if (process.env.QA_QUOTA !== '1') return json({ error: 'The quota hub is not configured' }, 404);
  const inHours = (h) => new Date(Date.now() + h * 3600e3).toISOString();
  const meter = (window_minutes, used_pct, resets_at, scope = null) => ({ window_minutes, scope, state: used_pct === null ? 'UNKNOWN' : 'OK', reason: 'ok', used_pct, resets_at, age_s: 240 });
  return json({ available: true, checked_at: Date.now(), at: new Date().toISOString(), mode: 'enforce', thresholds: { soft: 0.78, stop: 0.97 }, local_slot: { idle: true }, providers: [
    { provider: 'claude', state: 'OK', used_pct: 41, meters: [meter(300, 12.4, inHours(3)), meter(10080, 41, inHours(90)), meter(10080, 0, inHours(90), 'scope:qa')] },
    { provider: 'codex', state: 'STOP', used_pct: null, meters: [meter(300, null, inHours(2)), meter(10080, null, null)] },
    { provider: 'antigravity', state: 'STOP', used_pct: null, meters: [meter(300, 0, inHours(4)), meter(10080, 99.72, inHours(60)), meter(10080, 86, inHours(30), 'scope:qa')] },
  ] });
}
/** Answers a /api/cli-providers route, or returns false for any other path. */
function cliRoute(req, res, p, url, b, user, json) {
  if (p === '/api/qa-cli' && req.method === 'POST') {
    if (b.drop) for (const s of [...cliState.streams]) s.end();
    if (typeof b.busy === 'number') cliState.busy = b.busy;
    if (typeof b.timeoutMs === 'number') cliState.timeoutMs = b.timeoutMs;
    json({ ok: true });
    return true;
  }
  if (p === '/api/qa-sign-ins' && req.method === 'POST') { signIns = b; json({ ok: true }); return true; }
  if (!p.startsWith('/api/cli-providers')) return false;
  if (!CLI_RUNNER) { json({ error: 'not found' }, 404); return true; }
  const parts = p.split('/').slice(3); // [cli?, action?, loginId?, sub?]
  const err = (status, code, error, extra = {}) => json({ error, ...(code ? { code } : {}), ...extra }, status);
  if (parts.length === 0) {
    if (req.method !== 'GET') return err(405, null, 'Method not allowed.'), true;
    json({ providers: Object.keys(CLI_INFO).map((c) => cliProvider(user, c)) });
    return true;
  }
  const cli = parts[0];
  if (!CLI_INFO[cli]) return err(404, null, 'Not found.'), true;
  const action = parts[1];
  if (parts.length === 2 && action === 'enabled') {
    if (req.method !== 'PUT') return err(405, null, 'Method not allowed.'), true;
    if (cli === 'freebuff' || typeof b.enabled !== 'boolean' || Object.keys(b).length !== 1) return err(400, null, 'Bad request.'), true;
    if (b.enabled) cliOff.delete(`${user}:${cli}`); else cliOff.add(`${user}:${cli}`);
    json({ cli, enabled: b.enabled });
    return true;
  }
  if (parts.length === 2 && (action === 'refresh' || action === 'logout' || action === 'login')) {
    if (req.method !== 'POST') return err(405, null, 'Method not allowed.'), true;
    if (action === 'refresh') { cliRows(user)[cli].checkedAt = Date.now(); json(cliProvider(user, cli)); return true; }
    if (action === 'logout') {
      for (const l of cliState.logins.values()) if (l.user === user && l.cli === cli && !l.exit) cliEnd(l, 130, 'cancelled');
      cliRows(user)[cli] = { state: 'signed_out', plan: null, email: null, checkedAt: Date.now() };
      json(cliProvider(user, cli));
      return true;
    }
    if (cli === 'freebuff') return err(409, 'terminal_only', 'This program signs in from its own terminal.'), true;
    if (cliState.busy > 0) { cliState.busy -= 1; res.writeHead(429, { 'content-type': 'application/json', 'retry-after': '5' }); res.end(JSON.stringify({ error: 'The server is busy. Try again in a moment.', code: 'busy' })); return true; }
    const live = [...cliState.logins.values()].find((l) => l.user === user && l.cli === cli && !l.exit);
    if (live) return err(409, 'login_in_progress', 'A sign-in is already running.', { loginId: live.id, events: `/api/cli-providers/${cli}/login/${live.id}/events` }), true;
    const login = cliStart(user, cli);
    json({ loginId: login.id, expiresAt: login.expiresAt, events: `/api/cli-providers/${cli}/login/${login.id}/events` }, 201);
    return true;
  }
  if (action !== 'login' || !parts[2] || parts.length > 4) return err(404, null, 'Not found.'), true;
  const login = cliState.logins.get(parts[2]);
  if (!login || login.user !== user || login.cli !== cli) {
    // A cancel of an unknown login is idempotent for its owner; anyone else's id is 404, as an unknown one.
    if (!login && req.method === 'DELETE' && parts.length === 3) { res.writeHead(204); res.end(); return true; }
    return err(404, null, 'Not found.'), true;
  }
  const sub = parts[3];
  const done = () => { res.writeHead(204); res.end(); return true; };
  if (parts.length === 3) {
    if (req.method !== 'DELETE') return err(405, null, 'Method not allowed.'), true;
    cliEnd(login, 130, 'cancelled');
    return done();
  }
  if (sub === 'cancel') { if (req.method !== 'POST') return err(405, null, 'Method not allowed.'), true; cliEnd(login, 130, 'cancelled'); return done(); }
  if (sub === 'resize') {
    if (req.method !== 'POST') return err(405, null, 'Method not allowed.'), true;
    const ok = Number.isInteger(b.cols) && b.cols >= 20 && b.cols <= 400 && Number.isInteger(b.rows) && b.rows >= 5 && b.rows <= 200;
    if (!ok) return err(400, 'bad_body', 'Columns or rows out of range.'), true;
    login.size = { cols: b.cols, rows: b.rows };
    return done();
  }
  if (sub === 'input') {
    if (req.method !== 'POST') return err(405, null, 'Method not allowed.'), true;
    if (Buffer.byteLength(JSON.stringify(b)) > 4096) return err(413, 'too_large', 'That input is too large.'), true;
    if (login.exit) return err(409, 'login_ended', 'This sign-in has ended.'), true;
    if (typeof b.d !== 'string') return err(400, 'bad_body', 'Missing input.'), true;
    cliInput(login, b.d);
    return done();
  }
  if (sub === 'events') {
    if (req.method !== 'GET') return err(405, null, 'Method not allowed.'), true;
    res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store' });
    const write = (entry) => res.write(`id: ${entry.id}\ndata: ${JSON.stringify(entry.ev)}\n\n`);
    const afterRaw = req.headers['last-event-id'] ?? url.searchParams.get('after');
    const after = afterRaw != null && /^\d+$/.test(String(afterRaw)) ? Number(afterRaw) : null;
    if (after !== null && after >= login.dropped && after <= login.seq) {
      for (const entry of login.log) if (entry.id > after) write(entry);
    } else {
      // First attach, or the position is gone: the latest url (fresh id), the whole buffer as one replay `out` (fresh id), then exit and status.
      const outs = login.log.filter((e) => e.ev.t === 'out');
      if (login.lastUrl) write({ id: cliNextId(login), ev: login.lastUrl.ev });
      if (outs.length) write({ id: cliNextId(login), ev: { t: 'out', d: outs.map((e) => e.ev.d).join(''), replay: true } });
      for (const entry of login.log) if (entry.ev.t === 'exit' || entry.ev.t === 'status') write(entry);
    }
    if (login.exit) { res.end(); return true; }
    const ping = setInterval(() => res.write(': ping\n\n'), 20000);
    const stream = { send: write, end: () => { clearInterval(ping); login.listeners.delete(stream); cliState.streams.delete(stream); res.end(); } };
    login.listeners.add(stream);
    cliState.streams.add(stream);
    req.on('close', () => { clearInterval(ping); login.listeners.delete(stream); cliState.streams.delete(stream); });
    return true;
  }
  return err(404, null, 'Not found.'), true;
}

// QA_LIBRARY=on|stale|archive-down|empty|fail serves GET /api/model-library (see the route).
// QA_WORKSPACES=hermes,n8n serves those apps on /app/<id>/ (the switcher's health check and its frame); POST /api/qa-workspaces {down:['hermes']} stops one, {up:['hermes']} starts it again.
const workspaces = new Set((process.env.QA_WORKSPACES || '').split(',').filter((x) => ['hermes', 'novies-place', 'n8n'].includes(x)));
// QA_NOVIE_SCREEN=live|4001|4002|4004 serves her computer's screen as the front does (novie-screen-stub.cjs); POST /api/qa-novie-screen {mode, hand} changes it. QA_NOVIE_HAND=0: watching only.
const novieScreen = require('./novie-screen-stub.cjs')(process.env.QA_NOVIE_SCREEN);
// QA_NOVIE_TAB=1 makes the Agents tab a chat with a made-up Novie (novie-tab-stub.cjs); POST /api/qa-novie-tab {set:{...}} changes her, and its answer holds the made-up passkey.
const mail = require('./mail-stub.cjs')(process.env.QA_MAIL === '1'); // Settings > Mail; see that file
const novieTab = require('./novie-tab-stub.cjs')(process.env.QA_NOVIE_TAB === '1', Number(process.argv[2]), process.env.QA_NOVIE_HEAR === '1');
// Configured workspaces, as the server publishes them in /api/features (workspaceHermes / workspaceN8n). Fixed at start-up: POST /api/qa-workspaces only takes an app down, the flag stays, so the switcher still probes and shows the drop-out.
const configuredWorkspaces = new Set(workspaces);
const HOSTILE_TEST_HTML = `<!doctype html><html><body><p>safe</p><script>window.__pwned=1;</script><img src="https://evil.invalid/x.png" onerror="window.__pwned=2;"></body></html>`;
const noviesPlace = {
  state: process.env.QA_NOVIES_PLACE_STATE || 'ok',
  caption: 'Morning walk - clear tide, smooth stones by the jetty',
  generatedAt: new Date(Date.now() - 2 * 3600 * 1000).toISOString(),
  objectCount: 5,
  cap: 60,
  ageSeconds: process.env.QA_NOVIES_PLACE_STATE === 'stale' ? 9 * 86400 : 2 * 3600,
  snapshot: 'qa00000000000001',
  parts: 1,
  hiddenBytes: 0,
  stylesDropped: 0,
  covered: 0,
};
// A long page the way the server sends it: parts 1 to N, each part after the first behind its own marker.
const noviesPart = (n) => `${n > 1 ? `<span id="part-${n}"></span>` : `<h1>A long walk</h1>${noviesPlace.covered ? '<p>The gate key is <span class="np-covered" data-covered="">NP_COVERED</span>.</p>' : ''}`}${Array.from({ length: 40 }, (_, i) => `<p>Part ${n}, line ${i + 1}. The tide went out before breakfast and left a line of small shells along the wall.</p>`).join('')}`;
const SYNTHETIC_SHORE_HTML = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="referrer" content="no-referrer">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Novie's Place</title>
<style>
  :root { color-scheme: light dark; }
  * { box-sizing: border-box; }
  body { margin: 0; padding: 28px 24px; font-family: Georgia, "Times New Roman", serif; background: #f5f2eb; color: #2b2f33; line-height: 1.6; }
  .np-covered { padding: 0 .35em; border-radius: .35em; background: rgba(127,127,127,.22); }
  main { max-width: 720px; margin: 0 auto; }
  h1 { font-size: 1.5rem; font-weight: 500; margin: 0 0 6px; letter-spacing: -0.01em; }
  .muted { color: #5b636b; font-size: 0.9rem; margin: 0 0 20px; font-family: system-ui, -apple-system, sans-serif; }
  .card { background: #ffffff; border: 1px solid #dfd9cd; border-radius: 12px; padding: 18px 20px; margin-bottom: 16px; }
  .shore { display: flex; flex-wrap: wrap; gap: 10px; margin-top: 12px; }
  .obj { background: #f0ece2; border-left: 3px solid #6b8190; border-radius: 6px; padding: 8px 12px; font-family: system-ui, -apple-system, sans-serif; font-size: 0.85rem; }
  .chronicle { list-style: none; padding: 0; margin: 0; display: grid; gap: 10px; }
  .chronicle li { border-bottom: 1px solid rgba(128,128,128,0.18); padding-bottom: 10px; font-size: 0.95rem; }
  .chronicle li:last-child { border-bottom: 0; padding-bottom: 0; }
  .ts { font-family: system-ui, -apple-system, sans-serif; font-size: 0.78rem; color: #6b7280; display: block; margin-bottom: 2px; }
  @media (prefers-color-scheme: dark) {
    body { background: #191c1f; color: #e6e8ea; }
    .card { background: #22262a; border-color: #343a40; }
    .obj { background: #2a2f34; border-left-color: #7c93a3; color: #e6e8ea; }
    .muted { color: #a4acb3; }
    .ts { color: #9ea6ad; }
  }
</style>
</head>
<body>
<main aria-label="Synthetic shore snapshot">
  <h1>Quiet shore</h1>
  <p class="muted">Synthetic fixture snapshot (zero external resources, zero scripts).</p>
  <section class="card">
    <h2 style="font-size:1rem;margin:0;font-family:system-ui,-apple-system,sans-serif;font-weight:600;">Along the tideline (5 of 60)</h2>
    <div class="shore">
      <div class="obj stone">stone</div>
      <div class="obj shell">shell</div>
      <div class="obj light">light</div>
      <div class="obj driftwood">driftwood</div>
      <div class="obj glass">sea glass</div>
    </div>
  </section>
  <section class="card">
    <h2 style="font-size:1rem;margin:0 0 12px;font-family:system-ui,-apple-system,sans-serif;font-weight:600;">Recent visits</h2>
    <ul class="chronicle">
      <li><span class="ts">2026-12-21 · tended</span>Morning walk — clear tide, smooth stones by the jetty.</li>
      <li><span class="ts">2026-12-19 · tended</span>Low mist cleared before noon; left a pale shell near the bend.</li>
    </ul>
  </section>
</main>
</body>
</html>`;

http.createServer(async (req, res) => {
  const url = new URL(req.url, 'http://x');
  const p = url.pathname;
  const json = (v, status = 200) => { res.writeHead(status, { 'content-type': 'application/json' }); res.end(JSON.stringify(v)); };
  // The workspace switcher's apps (QA_WORKSPACES=hermes,n8n): the gateway's same-origin subpaths. One that is not served answers like the real gateway does, 404 JSON, never the page.
  if (p.startsWith('/app/')) {
    const id = p.split('/')[2] || '';
    if (id === 'novies-place' && workspaces.has(id)) {
      const common = {
        'x-content-type-options': 'nosniff',
        'referrer-policy': 'no-referrer',
        'cache-control': 'no-store, private',
        'vary': 'Cookie',
        'x-noevia-workspace': 'novies-place',
      };
      if (p === '/app/novies-place/meta') {
        res.writeHead(200, { ...common, 'content-type': 'application/json; charset=utf-8', 'content-security-policy': "default-src 'none'; frame-ancestors 'none'", 'x-frame-options': 'DENY' });
        const payload = (noviesPlace.state === 'missing' || noviesPlace.state === 'invalid')
          ? { state: noviesPlace.state, caption: null, generatedAt: null, objectCount: null, cap: null, ageSeconds: null }
          : noviesPlace;
        return res.end(JSON.stringify(payload));
      }
      if (p === '/app/novies-place/' || p === '/app/novies-place') {
        res.writeHead(200, {
          ...common,
          'content-type': 'text/html; charset=utf-8',
          'content-security-policy': "sandbox; default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'",
          'x-frame-options': 'SAMEORIGIN',
          'x-noevia-snapshot-state': noviesPlace.state,
        });
        if (noviesPlace.state === 'hostile') return res.end(HOSTILE_TEST_HTML);
        if (noviesPlace.parts === 1 && !noviesPlace.covered) return res.end(SYNTHETIC_SHORE_HTML);
        const upTo = Math.min(Math.max(Number(url.searchParams.get('parts')) || 1, 1), noviesPlace.parts);
        const shown = url.searchParams.get('show') === noviesPlace.snapshot;
        const parts = Array.from({ length: upTo }, (_, i) => noviesPart(i + 1)).join('').replace('NP_COVERED', shown ? 'synthetic-key-0001' : '•••• covered');
        return res.end(SYNTHETIC_SHORE_HTML.replace(/<main[\s\S]*<\/main>/, () => `<main>${parts}</main>`));
      }
    }
    if (workspaces.has(id)) { res.writeHead(200, { 'content-type': 'text/html' }); return res.end(`<!doctype html><title>Synthetic ${id}</title><body style="font:16px system-ui;padding:24px;background:#fff;color:#111"><h1 data-synthetic-app="${id}">Synthetic ${id} workspace</h1><p>Sample page served by the QA stub for the switcher check.</p></body>`); }
    res.writeHead(404, { 'content-type': 'application/json' });
    return res.end('{"error":"not found"}');
  }
  if (!p.startsWith('/api/') && !p.startsWith('/hermes/')) {
    // A3: the build the server would serve now. QA_VERSION=<id> reports it, so a page built with another STAMP_VERSION sees itself as stale and reloads once.
    if (p === '/version.json') { if (!process.env.QA_VERSION) { res.writeHead(404); return res.end(); } res.writeHead(200, { 'content-type': 'application/json', 'cache-control': 'no-store' }); return res.end(JSON.stringify({ version: process.env.QA_VERSION })); }
    // Like the real server, an address that is not a file (an old link such as /c/<chat> or /device) answers with the page.
    let file = path.join(DIST, p === '/' || p === '/index.html' ? 'ui-v2.html' : p);
    if (!path.extname(p) && (!fs.existsSync(file) || fs.statSync(file).isDirectory())) file = path.join(DIST, 'ui-v2.html');
    if (!file.startsWith(DIST) || !fs.existsSync(file) || fs.statSync(file).isDirectory()) { res.writeHead(404); return res.end(); }
    res.writeHead(200, { 'content-type': MIME[path.extname(file)] || 'application/octet-stream', ...(file.endsWith('.html') ? novieTab.page() : {}) });
    return fs.createReadStream(file).pipe(res);
  }
  if (novieTab.hear(req, res, p)) return undefined;
  const b = ['POST', 'PUT', 'PATCH', 'DELETE'].includes(req.method) ? await body(req) : {};
  let dm;
  // "Describe a change": the words in the request pick the answer (busy, model, nothing, broken, unreadable, slow, paper for a light look; anything else is a deep-sea look).
  if (p === '/api/mods/describe' && req.method === 'POST') {
    const said = String(b.text || ''); const no = (status, code) => json({ error: 'QA', code }, status);
    if (/busy/.test(said)) return no(409, 'busy');
    if (/model/.test(said)) return no(503, 'no_model');
    if (/nothing/.test(said)) return no(422, 'nothing');
    if (/broken/.test(said)) return no(502, 'no_answer');
    const look = /paper/.test(said)
      ? { name: 'Paper', version: '1.0.0', theme: { bg: '#faf7ef', surface: '#efe9db', text: '#23201a', accent: '#8a3b12' } }
      : /unreadable/.test(said)
      ? { name: 'Grey on grey', version: '1.0.0', theme: { bg: '#777777', surface: '#7a7a7a', text: '#808080', accent: '#757575' } }
      : { name: 'Deep sea', version: '1.0.0', theme: { bg: '#04141f', surface: '#0b2230', text: '#e6f3f7', accent: '#38b2ac', radius: 'soft', fontUi: 'geometric' } };
    return void setTimeout(() => { if (!res.destroyed) json({ mod: look }); }, /slow/.test(said) ? 5000 : 300);
  }
  if (p === '/api/qa-workspaces' && req.method === 'POST') { for (const x of b.down || []) workspaces.delete(x); for (const x of b.up || []) if (['hermes', 'novies-place', 'n8n'].includes(x)) workspaces.add(x); return json({ up: [...workspaces] }); }
  if (novieTab.serve(req, res, p, b)) return undefined;
  if (p === '/api/qa-novie-screen' && req.method === 'POST') { if (b.mode) novieScreen.set(b.mode); return json({ mode: b.mode, heard: novieScreen.heard(), hand: novieScreen.hand(b.hand) }); }
  if (p === '/api/qa-novies-place' && req.method === 'POST') {
    if (typeof b.state === 'string') noviesPlace.state = b.state;
    if (typeof b.caption === 'string') noviesPlace.caption = b.caption;
    if (typeof b.snapshot === 'string') noviesPlace.snapshot = b.snapshot;
    for (const k of ['ageSeconds', 'parts', 'hiddenBytes', 'stylesDropped', 'covered']) if (typeof b[k] === 'number') noviesPlace[k] = b[k];
    return json(noviesPlace);
  }
  if (p === '/api/auth/session') return state.signedIn ? json({ user: USER }) : json({ error: 'not signed in' }, 401);
  if (p === '/api/auth/login/password') {
    if (ACCOUNTS[b.username] && b.password === 'qa-v2-password') { USER = ACCOUNTS[b.username]; state.signedIn = true; return json({ user: USER }); }
    // A person whose password was set with an administrator's recovery link signs in with that password (qa/v2-recovery-link.cjs).
    const reset = state.people.find((x) => x.username === b.username && state.resetPasswords[x.id] && state.resetPasswords[x.id] === b.password);
    if (reset) { USER = { ...reset, diaryEnabled: true, onboarded: true }; state.signedIn = true; return json({ user: USER }); }
    return json({ error: 'Wrong username or password.' }, 401);
  }
  // Get-in links (v2 B5/B6): open /ui-v2.html?invite=qa-invite or ?recovery=qa-recover; any other token is refused as expired. A link made in
  // Settings > Members (qa-recover-<person id>) works once and sets that person's password.
  if (p === '/api/auth/invitations/accept') {
    if (b.token === 'qa-invite' && b.username && String(b.password || '').length >= 12) { state.signedIn = true; USER.username = b.username; USER.displayName = b.displayName || b.username; return json({ user: USER }); }
    return json({ error: b.token === 'qa-invite' ? 'Choose a password with at least 12 characters.' : 'That invitation is no longer valid.' }, 400);
  }
  if (p === '/api/auth/recovery/complete') {
    if (b.token === 'qa-recover' && String(b.password || '').length >= 12) return json({ ok: true });
    const made = /^qa-recover-(.+)$/.exec(String(b.token || ''));
    if (made && state.recoveryLinks.has(b.token) && String(b.password || '').length >= 12) {
      state.recoveryLinks.delete(b.token);
      state.resetPasswords[made[1]] = b.password;
      return json({ ok: true });
    }
    return json({ error: 'That recovery link is no longer valid.' }, 400);
  }
  if (p === '/api/auth/logout') { state.signedIn = false; return json({ ok: true }); }
  // B3 first-run setup (QA_SETUP=1): the server answers "not configured" until the wizard's account is made with the right code.
  if (p === '/api/setup/status') return json({ configured: !(process.env.QA_SETUP === '1' && !state.setupDone), publicOrigin: 'https://noevia.qa.invalid' });
  if (p === '/api/setup/complete' && req.method === 'POST') {
    if (state.setupDone || process.env.QA_SETUP !== '1') return json({ error: 'This server has already been set up.' }, 409);
    if (b.setupCode !== 'qa-setup-code') return json({ error: 'That setup code is not right.' }, 403);
    if (String(b.password || '').length < 12 || !b.username) return json({ error: 'Choose a username and a password of at least 12 characters.' }, 400);
    USER = { id: 'u-qa-first', username: b.username, displayName: b.displayName || b.username, role: 'admin', disabled: false, diaryEnabled: !!b.diaryEnabled, onboarded: false };
    ACCOUNTS[b.username] = USER; state.setupDone = true; state.signedIn = true;
    return json({ user: USER });
  }
  if (p === '/api/mail/google/back' && mail.serve(req, res, p, b, url.searchParams)) return undefined;
  if (!state.signedIn) return json({ error: 'not signed in' }, 401);
  if (mail.serve(req, res, p, b, url.searchParams)) return undefined;
  if (p === '/api/admin/quota-hub') return quotaHub(json);
  if (cliRoute(req, res, p, url, b, USER.username, json)) return;
  if (p === '/api/profile' && req.method === 'GET') return json({ user: USER, passkeys: state.passkeys, sessions: qaSessions(now) });
  { const m = /^\/api\/auth\/sessions\/([^/]+)$/.exec(p); if (m && req.method === 'DELETE' && qaDevices) {
    if (DEVICES === 'fail') return json({ error: 'Internal error' }, 500);
    const before = qaDevices.length;
    qaDevices = qaDevices.filter((d) => (m[1] === 'others' ? d.current || (DEVICES === 'some' && d.id === 'd3') : d.id !== m[1]));
    if (m[1] === 'others') return json({ ok: true, ended: before - qaDevices.length });
    return json({ ok: true }, qaDevices.length < before ? 200 : 404);
  } }
  { const m = /^\/api\/auth\/passkeys\/([^/]+)$/.exec(p); if (m && req.method === 'PATCH') {
    const id = decodeURIComponent(m[1]);
    const pk = state.passkeys.find((x) => x.id === id);
    if (!pk) return json({ ok: false }, 404);
    pk.name = String(b.name || '').trim().slice(0, 80);
    return json({ ok: true });
  } }
  { const m = /^\/api\/auth\/passkeys\/([^/]+)$/.exec(p); if (m && req.method === 'DELETE') {
    const id = decodeURIComponent(m[1]);
    const before = state.passkeys.length;
    state.passkeys = state.passkeys.filter((x) => x.id !== id);
    return json({ ok: state.passkeys.length < before }, state.passkeys.length < before ? 200 : 404);
  } }
  if (p === '/api/profile') { USER.displayName = b.displayName || USER.displayName; return json({ user: USER }); }
  if (p === '/api/profile/onboarding' && req.method === 'POST') { USER.onboarded = true; return json({ onboarded: true }); }
  if (p === '/api/features' && req.method === 'GET') return json({ flags: { ...(TALK ? { diaryTalk: true } : {}), ...novieTab.flag, ...mail.flag, ...(AGENT_STATES ? { agents: true } : {}), nativeClientAuth: process.env.QA_NATIVE === '1', chatFraming: process.env.QA_FRAMING === '1', codeHarness: CODE_ON || HARNESSES_ON, deepResearch: ['1', 'fail', 'unavailable'].includes(RESEARCH), browserExecutor: ['1', 'noproxy', 'down'].includes(BROWSER), chatgptOAuth: process.env.QA_CHATGPT === '1', engineView: ENGINE_VIEW, perChatModel: PER_CHAT_MODEL, memorySettings: MEMORY_SETTINGS, generativeUi: GENUI, steerQueue: STEER_QUEUE, ...(configuredWorkspaces.has('hermes') ? { workspaceHermes: true } : {}), ...(configuredWorkspaces.has('novies-place') ? { workspaceNoviesPlace: true } : {}), ...(configuredWorkspaces.has('n8n') ? { workspaceN8n: true } : {}), ...(novieScreen.on ? { workspaceNovieComputer: true, workspaceNovieHand: process.env.QA_NOVIE_HAND !== '0' } : {}), ...(AI_PANE ? { aiPane: true, aiProviders: true } : {}), ...(CATALOG ? { modelCatalog: true } : {}), ...(CLI_RUNNER ? { cliSignIn: true } : {}), ...(SLOTS ? { aiPane: true, aiProviders: true, aiSlots: SLOTS === 'routing' } : {}) } });
  if (p === '/api/profile/sharing') {
    const available = process.env.QA_SHARING !== 'unavailable';
    if (req.method === 'PUT') { state.sharing.scope = b.scope === 'lan' ? 'lan' : 'off'; }
    return json({ available, reason: available ? undefined : 'The operator has not configured a file-sharing endpoint.', reasonId: available ? undefined : 'not-configured', scope: state.sharing.scope, endpointScope: 'lan', cleartext: true, port: 8022, url: `http://noevia.qa.invalid:8022/dav/${USER.username}`, eligible: !!USER.diaryEnabled });
  }
  if (p === '/api/profile/app-passwords' && req.method === 'GET') return json({ appPasswords: state.appPasswords });
  if (p === '/api/profile/app-passwords' && req.method === 'POST') {
    if (process.env.QA_FAIL_DEVICES === '1') return json({ error: 'boom' }, 500);
    const made = { id: `qa-ap${Date.now()}`, name: String(b.name || '').slice(0, 80), scope: b.scope === 'public' ? 'public' : 'lan', createdAt: Date.now(), lastUsedAt: null };
    state.appPasswords.push(made);
    return json({ id: made.id, password: 'qa-synthetic-app-password-7x2k9q' });
  }
  { const m = /^\/api\/profile\/app-passwords\/([^/]+)$/.exec(p); if (m && req.method === 'DELETE') { if (process.env.QA_FAIL_DEVICES === '1') return json({ error: 'boom' }, 500); state.appPasswords = state.appPasswords.filter((x) => x.id !== m[1]); return json({ ok: true }); } }
  // A6 /device: with QA_NATIVE=1 the code BCDF-GHJK is a pending sign-in from "QA Noevia for Mac"; TOOMANY-X (any other code) is refused 404. Approving adds the app to the list.
  if (p === '/api/auth/device/lookup' && req.method === 'POST') {
    if (process.env.QA_NATIVE !== '1') return json({ error: 'Not found.' }, 404);
    if (b.user_code !== 'BCDF-GHJK') return json({ error: 'No such code.' }, 404);
    return json({ clientName: 'QA Noevia for Mac', userCode: 'BCDF-GHJK', requestedAt: now - 120000, expiresAt: now + 480000, ip: '10.250.0.50', userAgent: 'QA Mac app' });
  }
  if (p === '/api/auth/device/approve' && req.method === 'POST') {
    if (process.env.QA_NATIVE !== '1') return json({ error: 'Not found.' }, 404);
    if (process.env.QA_FAIL_DEVICES === '1') return json({ error: 'boom' }, 500);
    return json({ ok: true, approved: !!b.approve, clientName: 'QA Noevia for Mac' });
  }
  if (p === '/api/auth/devices' && req.method === 'GET') return process.env.QA_NATIVE === '1' ? json({ devices: state.nativeDevices }) : json({ error: 'Not found.' }, 404);
  { const m = /^\/api\/auth\/devices\/([^/]+)$/.exec(p); if (m && req.method === 'DELETE') { if (process.env.QA_FAIL_DEVICES === '1') return json({ error: 'boom' }, 500); state.nativeDevices = state.nativeDevices.filter((x) => x.id !== m[1]); return json({ ok: true }); } }
  if (p === '/api/profile/features') { USER.diaryEnabled = !!b.diaryEnabled; return json({ diaryEnabled: USER.diaryEnabled }); }
  // noevia-rs lib.rs `hidden_project_path` (sbstndalton/noevia#2446, noevia-rs#896): no /api/projects/<id> route may name an assistant's backing project.
  if (/^\/api\/projects\/specialist-/.test((() => { try { return decodeURIComponent(p); } catch { return p; } })())) return json({ error: 'no such project' }, 404);
  if (p === '/api/workspace') return json({ projects: state.projects, freeChats: state.freeChats });
  if (process.env.QA_PROJECT_PROVIDER && !state.cloudSeeded && state.projects[0]) { state.cloudSeeded = true; Object.assign(state.projects[0], { provider: process.env.QA_PROJECT_PROVIDER, routing: 'manual', model: 'gpt-5' }); }
  if (p === '/api/projects' && req.method === 'POST') { const pr = { id: `proj-${Date.now()}`, name: b.name, goal: b.goal || '', instructions: '', memories: [], files: [], routing: 'auto', chats: [] }; state.projects.push(pr); return json(pr); }
  const delProject = /^\/api\/projects\/([^/]+)$/.exec(p);
  if (delProject && req.method === 'DELETE') { state.projects = state.projects.filter((x) => x.id !== delProject[1]); return json({ ok: true }); }
  if (p === '/api/freechats') { const before = new Map(state.freeChats.map((c) => [c.id, c])); state.freeChats = mergeSaved(state.freeChats, (b.chats || []).map((c) => keepModelChoice(c, before.get(c.id)))); return json({ ok: true }); }
  let m;
  if ((m = /^\/api\/projects\/([^/]+)\/chats$/.exec(p))) { const pr = state.projects.find((x) => x.id === m[1]); if (pr) { const before = new Map((pr.chats || []).map((c) => [c.id, c])); pr.chats = mergeSaved(pr.chats, (b.chats || []).map((c) => keepModelChoice(c, before.get(c.id)))); } return json({ ok: true }); }
  if ((m = /^\/api\/projects\/([^/]+)\/config$/.exec(p))) {
    const pr = m[1] === 'diary-extras' && state.diaryExtras ? state.diaryExtras : state.projects.find((x) => x.id === m[1]);
    let said = [200, { ok: true }];
    if (pr) {
      const prevFiles = Array.isArray(pr.files) ? [...pr.files] : [];
      said = require('./project-was.cjs').configure(pr, b);
      if (said[0] !== 200) return json(said[1], said[0]);
      if (typeof b.name === 'string' && b.name.trim()) pr.name = b.name.trim().slice(0, 120);
      if (Array.isArray(b.sourceFolders)) pr.sourceFolders = b.sourceFolders.filter((x) => typeof x === 'string' && x.trim()).map((x) => x.trim()).slice(0, 10);
      if (Array.isArray(b.files)) {
        const fromFolders = prevFiles.filter((f) => f && f.source);
        const room = Math.max(0, 1000 - fromFolders.length);
        const own = [];
        for (const f of b.files) {
          if (own.length >= room) break;
          if (!f || typeof f.name !== 'string' || f.source) continue;
          const existing = prevFiles.find((p0) => p0 && !p0.source && p0.name === f.name);
          if (typeof f.content === 'string') {
            if (existing && (existing.document || existing.attachment)) continue;
            own.push({ name: f.name.slice(0, 200), content: f.content.slice(0, 200000) });
          } else if (existing) {
            own.push(existing);
          }
        }
        pr.files = [...fromFolders, ...own];
      }
      if (b.model === null) delete pr.model;
    }
    return json(said[1]);
  }
  // Project files (v2 Projects): upload runs as a job the page polls; a name already stored is refused as classic's server does; synthetic only.
  if ((m = /^\/api\/projects\/([^/]+)\/upload$/.exec(p)) && req.method === 'POST') {
    const pr = state.projects.find((x) => x.id === m[1]) || Object.values(state.contexts).find((x) => x.id === m[1]);
    if (!pr) return json({ error: 'No such project.' }, 404);
    const folder = `QA/Projects/${pr.id}`;
    const reqName = String(b.name || '');
    const stored = b.relativePath ? `${folder}/${b.relativePath}` : `${folder}/Text/${reqName}`;
    if (!b.relativePath && pr.files.some((f) => (!f.source || f.source === folder) && (f.name.split('/').pop() || f.name).toLowerCase() === reqName.toLowerCase())) {
      return json({ error: 'A source with that name already exists.', code: 'sourceExists' }, 409);
    }
    if (pr.files.length >= 1000) return json({ error: 'A project holds at most 1000 sources.', code: 'projectLimit' }, 400);
    const rawBuf = Buffer.from(String(b.dataBase64 || ''), 'base64');
    const bytes = rawBuf.length;
    const shaId = require('node:crypto').createHash('sha256').update(rawBuf).digest('hex');
    pr.projectFolder = folder;
    pr.files = pr.files.filter((f) => f.name !== stored);
    // A picture is kept as a vision asset with an id the chat sends as turnImageIds; anything else is read as text.
    const picture = /\.(png|jpe?g|gif|webp)$/i.test(reqName);
    const assetId = picture ? `asset-${Date.now()}-${pr.files.length}` : undefined;
    pr.files.push({ name: stored, source: folder, attachment: { id: shaId, bytes, group: picture ? 'Image' : 'Text', state: picture ? 'vision' : 'extracted' } });
    state.jobs = state.jobs || {};
    const jid = `job-${Date.now()}-${Object.keys(state.jobs).length}`;
    state.jobs[jid] = { done: true, status: 200, body: { name: reqName, path: stored, bytes, attachment: { state: picture ? 'vision' : 'extracted', group: picture ? 'Image' : 'Text', ...(assetId ? { assetId } : {}) } } };
    return json({ poll: `/api/jobs/${jid}` });
  }
  // A free chat's own storage ("attachments project"): made on first use, never listed with the projects.
  if ((m = /^\/api\/chats\/([^/]+)\/context$/.exec(p))) {
    state.contexts = state.contexts || {};
    if (req.method === 'POST' && !state.contexts[m[1]]) state.contexts[m[1]] = { id: `ctx-${m[1]}`, name: 'Chat files', goal: '', instructions: '', memories: [], files: [], routing: 'auto', chats: [] };
    return json({ project: state.contexts[m[1]] || null });
  }
  if ((m = /^\/api\/jobs\/([^/]+)$/.exec(p))) return json((state.jobs || {})[m[1]] || { done: true, status: 404, body: { error: 'No such job.' } });
  if ((m = /^\/api\/projects\/([^/]+)\/files$/.exec(p)) && req.method === 'DELETE') { const pr = state.projects.find((x) => x.id === m[1]) || Object.values(state.contexts || {}).find((x) => x.id === m[1]); if (pr) pr.files = pr.files.filter((f) => f.name !== b.path); return json({ ok: true }); }
  if ((m = /^\/api\/projects\/([^/]+)\/assets\/([^/]+)$/.exec(p)) && req.method === 'DELETE') { const pr = state.projects.find((x) => x.id === m[1]); if (pr) pr.assets = (pr.assets || []).filter((a) => a.id !== m[2]); return json({ ok: true }); }
  if ((m = /^\/api\/projects\/([^/]+)\/folder-import\/plan$/.exec(p))) {
    const pr = state.projects.find((x) => x.id === m[1]);
    const have = new Set((pr ? pr.files : []).map((f) => f.name.split('/').slice(3).join('/')));
    const accepted = [], unchanged = [];
    for (const e of b.entries || []) (have.has(e.path) ? unchanged : accepted).push(have.has(e.path) ? { path: e.path } : { path: e.path, size: e.size, change: 'new' });
    return json({ importId: `imp-${Date.now()}`, limits: { maxFiles: 1000, maxBytes: 104857600, projectSources: 1000, projectDocuments: 200, projectImages: 12 }, accepted, unchanged, skipped: [] });
  }
  if ((m = /^\/api\/freechats\/([^/]+)$/.exec(p))) { state.freeChats = state.freeChats.filter((c) => c.id !== m[1]); return json({ ok: true }); }
  if ((m = /^\/api\/chats\/([^/]+)\/move$/.exec(p))) {
    const id = m[1];
    if (id === TOO_LONG_CHAT) { tooLongMoves++; return json({ error: 'this chat is too long, start a new chat' }, 413); }
    let meta = state.freeChats.find((c) => c.id === id);
    state.freeChats = state.freeChats.filter((c) => c.id !== id);
    for (const pr of state.projects) { meta = meta || pr.chats.find((c) => c.id === id); pr.chats = pr.chats.filter((c) => c.id !== id); }
    if (b.frame) meta.frame = b.frame;
    if (b.projectId) state.projects.find((x) => x.id === b.projectId).chats.unshift(meta); else state.freeChats.unshift(meta);
    return json({ ok: true, from: null });
  }
  if ((m = /^\/api\/chats\/([^/]+)\/history$/.exec(p))) {
    if (req.method === 'GET') return json({ history: state.history[m[1]] || [], revision: state.revision[m[1]] || 'r0' });
    if (m[1] === TOO_LONG_CHAT) { tooLongSaves++; return json({ error: 'this chat is too long, start a new chat' }, 413); }
    if (detach.holdNextSaveMs) { const ms = detach.holdNextSaveMs; detach.holdNextSaveMs = 0; await new Promise((r) => setTimeout(r, ms)); }
    const hist = Array.isArray(b.history) ? b.history : [];
    (detach.posts[m[1]] = detach.posts[m[1]] || []).push({ at: Date.now(), entries: hist.length, lastRole: hist[hist.length - 1]?.role ?? null, last: hist[hist.length - 1] ?? null });
    // QA_CONFLICTS=1 (#4638): as the real server, a save made from an older revision is refused with the copy the server has.
    if (process.env.QA_CONFLICTS === '1') {
      const now = state.revision[m[1]] || 'r0';
      if ((b.baseRevision || 'r0') !== now) return json({ history: state.history[m[1]] || [], revision: now }, 409);
      state.history[m[1]] = b.history; state.revision[m[1]] = `r${++conflictRevision}`;
      return json({ ok: true, revision: state.revision[m[1]] });
    }
    state.history[m[1]] = b.history; state.revision[m[1]] = `r${Date.now()}`;
    return json({ ok: true, revision: state.revision[m[1]] });
  }
  if (p === '/api/qa-too-long-saves') return json({ saves: tooLongSaves, moves: tooLongMoves });
  if ((m = /^\/api\/chats\/([^/]+)\/export$/.exec(p))) { res.writeHead(200, { 'content-type': 'text/markdown', 'content-disposition': 'attachment; filename="qa-chat.md"' }); return res.end('# QA chat\n'); }
  if (p === '/api/chats/search') return json({ chats: (url.searchParams.get('q') || '').includes('kv') ? ['qa-c1'] : [], truncated: false });
  // G13/G14 admin routes. A member is refused with 403, as the real server does.
  if (p.startsWith('/api/admin/')) {
    if (USER.role !== 'admin') return json({ error: 'Administrator access is required.' }, 403);
    if (p === '/api/admin/users' && req.method === 'GET') return json({ users: state.people });
    if (p === '/api/admin/invitations' && req.method === 'POST') return json({ token: `qa-invite-${Date.now()}`, expiresAt: Date.now() + 86400000 });
    if ((m = /^\/api\/admin\/users\/([^/]+)\/recovery$/.exec(p)) && req.method === 'POST') { state.recoveryLinks.add(`qa-recover-${m[1]}`); return json({ token: `qa-recover-${m[1]}`, expiresAt: Date.now() + 3600000 }); }
    if ((m = /^\/api\/admin\/users\/([^/]+)\/disabled$/.exec(p)) && req.method === 'PUT') { const u = state.people.find((x) => x.id === m[1]); if (!u) return json({ error: 'No such person.' }, 404); u.disabled = !!b.disabled; return json({ ok: true }); }
    if ((m = /^\/api\/admin\/users\/([^/]+)$/.exec(p)) && req.method === 'DELETE') {
      const u = state.people.find((x) => x.id === m[1]);
      if (!u) return json({ error: 'No such person.' }, 404);
      if (b.username !== u.username) return json({ error: 'The username did not match.' }, 400);
      state.people = state.people.filter((x) => x !== u); return json({ ok: true });
    }
    if (p === '/api/admin/features' && req.method === 'GET') return json({ features: state.features });
    if ((m = /^\/api\/admin\/features\/([^/]+)$/.exec(p)) && req.method === 'PUT') {
      const f = state.features.find((x) => x.name === m[1]);
      if (!f) return json({ error: 'No such feature.' }, 404);
      if (f.locked) return json({ error: 'That feature is fixed by the server setup.' }, 409);
      f.enabled = !!b.enabled; f.source = 'admin'; f.pendingRestart = f.name === 'deepResearch';
      return json(f);
    }
    if (p.startsWith('/api/admin/offsite-backup')) {
      const bk = state.backup;
      if (p === '/api/admin/offsite-backup' && req.method === 'GET') return json(bk);
      if (p === '/api/admin/offsite-backup/recovery-key' && req.method === 'GET') { res.writeHead(200, { 'content-type': 'text/plain', 'content-disposition': 'attachment; filename="noevia-backup-key.txt"' }); return res.end('QA-SYNTHETIC-RECOVERY-KEY-0000-1111-2222-3333\n'); }
      if (req.method === 'POST') {
        if (process.env.QA_FAIL_BACKUP === '1' && !p.endsWith('/google/disconnect')) return json({ error: 'boom' }, 500);
        if (p.endsWith('/run')) { await new Promise((r) => setTimeout(r, 600)); bk.lastBackup = { at: Date.now(), id: `qa-b${Date.now()}`, files: 1250, uploadedBytes: 2048 }; bk.snapshots += 1; return json({ ok: true }); }
        if (p.endsWith('/verify')) { await new Promise((r) => setTimeout(r, 600)); bk.lastVerify = { at: Date.now(), verifiedAt: Date.now(), id: 'qa-b1', files: 50 }; return json({ ok: true }); }
        if (p.endsWith('/new-store')) { bk.lastError = null; return json({ ok: true }); }
        if (p.endsWith('/google/connect')) { state.backupSlot = null; bk.google = { configured: true, state: 'pending', userCode: 'QA-CODE-1234', verificationUrl: 'https://google.qa.invalid/device', expiresAt: Date.now() + 600000 }; return json(bk.google); }
        if (p.endsWith('/google/disconnect')) { bk.google = { configured: true, state: 'disconnected' }; return json({ ok: true }); }
        if (p.endsWith('/copy')) { if (bk.google.state === 'connected') bk.google.copy = { state: 'ok', at: Date.now(), message: '' }; return json({ ok: true }); }
      }
      return json({ error: 'Not found.' }, 404);
    }
    if (p === '/api/admin/web-address' && req.method === 'GET') return json(state.webAddress);
    if (p === '/api/admin/web-address' && req.method === 'POST') {
      let o; try { o = new URL(String(b.origin || '')); } catch { return json({ error: 'That is not a web address.' }, 400); }
      if (/unreachable/.test(o.hostname) && !b.force) return json({ error: 'That address could not be reached from the server.', unreachable: true }, 400);
      state.webAddress = { ...state.webAddress, previous: [...new Set([...state.webAddress.previous, state.webAddress.origin])].filter((x) => x !== o.origin), origin: o.origin, rpId: o.hostname };
      return json(state.webAddress);
    }
    if (p === '/api/admin/web-address/remove' && req.method === 'POST') { state.webAddress.previous = state.webAddress.previous.filter((x) => x !== b.origin); return json(state.webAddress); }
    if (p === '/api/admin/decision-settings' || p === '/api/admin/decision-settings/test') {
      if (!state.a83cDecision) {
        state.a83cDecision = { url: 'http://127.0.0.1:8040', timeoutMs: 1500, source: 'deployment', machineUrl: null };
      }
      const isPrivateHost = (host) => {
        const h = String(host || '').replace(/^\[|\]$/g, '').toLowerCase();
        if (!h) return false;
        if (h === 'localhost' || h === '::1' || h.endsWith('.example')) return true;
        const parts = h.split('.');
        if (parts.length === 4 && parts.every((x) => /^\d+$/.test(x) && Number(x) <= 255)) {
          const [a, c, d, e] = parts.map(Number);
          if ((a === 169 && c === 254 && d === 169 && e === 254) || (a === 100 && c === 100 && d === 100 && e === 200)) return false;
          return a === 127 || a === 10 || (a === 172 && c >= 16 && c <= 31) || (a === 192 && c === 168) || (a === 169 && c === 254);
        }
        return false;
      };
      const decisionView = () => {
        const d = state.a83cDecision;
        const machine = d.machineUrl || null;
        return {
          url: machine || d.url,
          timeoutMs: d.timeoutMs,
          ...(d.model ? { model: d.model } : {}),
          source: machine ? 'machine' : d.source,
        };
      };
      const validateDecision = (input) => {
        const rawUrl = typeof input.url === 'string' ? input.url.trim() : '';
        const timeoutMs = Number(input.timeoutMs);
        if (!rawUrl || !Number.isInteger(timeoutMs) || timeoutMs < 100 || timeoutMs > 2000) {
          return { err: { status: 400, body: { error: 'Invalid input.', errorId: 'invalidInput' } } };
        }
        let parsed;
        try { parsed = new URL(rawUrl); } catch { return { err: { status: 400, body: { error: 'Invalid URL.', errorId: 'invalidUrl' } } }; }
        if (!['http:', 'https:'].includes(parsed.protocol) || parsed.username || parsed.password || (parsed.pathname && parsed.pathname !== '/') || parsed.search || parsed.hash || !isPrivateHost(parsed.hostname)) {
          return { err: { status: 400, body: { error: 'Invalid URL.', errorId: 'invalidUrl' } } };
        }
        const model = typeof input.model === 'string' ? input.model.trim() : '';
        if (model && !['Synthetic-Decision-Fast', 'Synthetic-Decision-Standard'].includes(model)) {
          return { err: { status: 400, body: { error: 'Invalid model.', errorId: 'invalidModel' } } };
        }
        return { ok: { url: parsed.origin, timeoutMs, model } };
      };
      if (p === '/api/admin/decision-settings/test' && req.method === 'POST') {
        const v = validateDecision(b);
        if (v.err) return json(v.err.body, v.err.status);
        if (v.ok.url.includes('unreachable') || v.ok.url.includes(':9999')) {
          return json({ error: 'Not ready.', errorId: 'notReady' }, 502);
        }
        return json({ ok: true, message: 'Decision service is ready. No inference was run.', messageId: 'ready' });
      }
      if (req.method === 'GET') return json(decisionView());
      if (req.method === 'DELETE' || (req.method === 'PUT' && b.reset === true)) {
        state.a83cDecision = { url: 'http://127.0.0.1:8040', timeoutMs: 1500, source: 'deployment', machineUrl: state.a83cDecision.machineUrl || null };
        return json(decisionView());
      }
      if (req.method === 'PUT') {
        const v = validateDecision(b);
        if (v.err) return json(v.err.body, v.err.status);
        state.a83cDecision = {
          url: v.ok.url,
          timeoutMs: v.ok.timeoutMs,
          ...(v.ok.model ? { model: v.ok.model } : {}),
          source: 'admin',
          machineUrl: state.a83cDecision.machineUrl || null,
        };
        return json(decisionView());
      }
    }
    if (p === '/api/admin/service-tokens' && req.method === 'GET') {
      const now = Date.now();
      state.serviceTokens = state.serviceTokens.filter((t) => t.never || (typeof t.expiresAt === 'number' && t.expiresAt > now));
      return json({
        tokens: state.serviceTokens.map(({ id, label, scopes, ownerClass, createdAt, lastUsedAt, expiresAt, never }) => ({
          id,
          label,
          scopes: [...scopes],
          ownerClass: Boolean(ownerClass || scopes.includes('inference:owner')),
          createdAt,
          lastUsedAt,
          expiresAt: never ? null : expiresAt,
          never: Boolean(never),
        })),
      });
    }
    if (p === '/api/admin/service-tokens' && req.method === 'POST') {
      const validScopes = new Set(['chat', 'agent', 'brain_read', 'web_search', 'inference', 'inference:local', 'inference:owner', 'inference:swap', 'workspace:hermes']);
      const label = typeof b.label === 'string' ? b.label : '';
      if (!/^[a-z0-9-]{1,32}$/.test(label)) return json({ error: 'label must be 1 to 32 characters: a-z, 0-9 and -' }, 400);
      if (!Array.isArray(b.scopes) || b.scopes.length === 0 || b.scopes.some((x) => typeof x !== 'string' || !validScopes.has(x))) {
        return json({ error: 'scopes must be a non-empty list of: chat, agent, brain_read, web_search, inference, inference:local, inference:owner, inference:swap' }, 400);
      }
      const scopes = [...new Set(b.scopes)].sort();
      const ownerClass = scopes.includes('inference:owner');
      if (ownerClass && !scopes.includes('inference') && !scopes.includes('inference:local')) {
        return json({ error: 'inference:owner requires inference or inference:local' }, 400);
      }
      const never = b.days === 'never';
      const maxDays = scopes.includes('workspace:hermes') ? 30 : 90;
      let expiresAt = null;
      const now = Date.now();
      if (!never) {
        const days = b.days === undefined || b.days === null ? maxDays : Number(b.days);
        if (!Number.isFinite(days) || days < 1) return json({ error: 'days must be a number of at least 1, or "never"' }, 400);
        const clampedDays = Math.min(maxDays, Math.floor(days));
        expiresAt = now + clampedDays * 86400000;
      }
      state.serviceTokens = state.serviceTokens.filter((t) => t.never || (typeof t.expiresAt === 'number' && t.expiresAt > now));
      if (state.serviceTokens.length >= 6) return json({ error: 'at most 6 service tokens: revoke one first' }, 409);
      if (state.serviceTokens.some((t) => t.label === label)) return json({ error: 'a service token with that label exists' }, 409);
      const id = crypto.randomBytes(16).toString('hex');
      const token = `nvs_qa_${crypto.randomBytes(18).toString('hex')}`;
      state.serviceTokens.push({ id, label, scopes, ownerClass, createdAt: now, lastUsedAt: now, expiresAt, never });
      return json({ id, label, token, expiresAt, never, scopes, ownerClass }, 201);
    }
    if ((m = /^\/api\/admin\/service-tokens\/([0-9a-f]{32})$/.exec(p)) && req.method === 'PATCH') {
      const never = b.days === 'never';
      if (!never && !(typeof b.days === 'number' && b.days >= 1)) return json({ error: 'days must be a number of at least 1, or "never"' }, 400);
      const tok = state.serviceTokens.find((t) => t.id === m[1]);
      if (!tok) return json({ error: 'not found' }, 404);
      const now = Date.now();
      if (!tok.never && !(tok.expiresAt > now)) return json({ error: 'this token has ended: create a new one' }, 409);
      tok.never = never;
      tok.expiresAt = never ? null : now + Math.min(tok.scopes.includes('workspace:hermes') ? 30 : 90, Math.floor(b.days)) * 86400000;
      return json({ id: tok.id, expiresAt: tok.expiresAt, never });
    }
    if ((m = /^\/api\/admin\/service-tokens\/([0-9a-f]{32})$/.exec(p)) && req.method === 'DELETE') {
      const before = state.serviceTokens.length;
      state.serviceTokens = state.serviceTokens.filter((t) => t.id !== m[1]);
      if (state.serviceTokens.length === before) return json({ error: 'not found' }, 404);
      return json({ ok: true });
    }
    return json({ error: 'Not found.' }, 404);
  }
  // C7: GET ?chat= lists the account's open questions in that chat; a POST answers one and (stub) finishes the turn.
  if (p === '/api/tool-approvals' && req.method === 'GET') return json({ pending: state.approvals.filter((a) => a.chat === url.searchParams.get('chat')).map(({ chat, ...q }) => q) });
  if ((m = /^\/api\/tool-approvals\/([^/]+)$/.exec(p)) && req.method === 'POST') {
    // #2968: a kept turn waits on this card, its page there or gone.
    const waiting = [...detach.running.values()].find((x) => x.card === m[1]);
    if (waiting) { waiting.answer(b.decision); return json({ ok: true }); }
    // "/ui confirm-tool": the reply that waits on this card goes on (or stops) once it is answered.
    const held = genuiState.approvalStreams.get(m[1]);
    if (held) {
      genuiState.approvalStreams.delete(m[1]);
      const deny = b.decision === 'deny';
      held.send({ type: 'tool_result', index: 0, name: 'files_write', ...(deny ? { declined: true, text: 'Not approved.' } : { applied: true, target: 'Notes/qa-worker.md', text: 'Saved.' }) });
      held.send({ type: 'done', model: held.model });
      held.res.end();
      return json({ ok: true });
    }
    const q = state.approvals.find((a) => a.id === m[1]);
    if (!q) return json({ error: 'That question is no longer open.' }, 404);
    state.approvals = state.approvals.filter((a) => a !== q);
    state.history[q.chat] = [...(state.history[q.chat] || []), { role: 'assistant', content: b.decision === 'deny' ? 'Synthetic reply: understood, I left the file alone.' : 'Synthetic reply: done, the file is updated.', model: 'Synthetic-27B' }];
    state.revision[q.chat] = `r${Date.now()}`;
    return json({ ok: true });
  }
  // web#301 (noevia-rs#931): the explicit Stop of a kept turn; the stub's QA view of what was stopped, appended and saved.
  if (p === '/api/chat/running' && req.method === 'POST') return json({ running: detach.running.has(String(b.chatId || '')) });
  if (p === '/api/chat/stop' && req.method === 'POST') {
    const cid = String(b.chatId || '');
    const turn = detach.running.get(cid);
    const held = steerQueueState.heldStreams.get(cid);
    detach.stops.push({ at: Date.now(), chatId: b.chatId ?? null, csrf: req.headers['x-csrf-token'] || null, running: !!(turn || held) });
    if (turn) {
      const save = turn.stop().then(() => 'saved');
      if (detach.stopAnswer === 'old') return json({ stopped: true });
      return json({ stopped: true, save: await Promise.race([save, new Promise((r) => setTimeout(() => r('pending'), 4000))]) });
    }
    if (held) {
      steerQueueState.heldStreams.delete(cid);
      if (!held.res.writableEnded) held.res.end();
      return json({ stopped: true });
    }
    return json({ stopped: false });
  }
  if (p === '/api/qa-detach') {
    if (req.method === 'POST' && ['kept', 'notkept', 'off'].includes(b.mode)) detach.mode = b.mode;
    if (req.method === 'POST' && Number.isFinite(b.holdNextSaveMs)) detach.holdNextSaveMs = b.holdNextSaveMs;
    if (req.method === 'POST' && b.expireCards === true) for (const turn of [...detach.running.values()]) turn.expire?.();
    if (req.method === 'POST' && Number.isFinite(b.stopSaveMs)) detach.stopSaveMs = b.stopSaveMs;
    if (req.method === 'POST' && ['old', 'new'].includes(b.stopAnswer)) detach.stopAnswer = b.stopAnswer;
    return json({ mode: detach.mode, stops: detach.stops, appends: detach.appends, posts: detach.posts, running: [...detach.running.keys()] });
  }
  if (TALK) {
    const said = TALK.handle(p + url.search, req.method, b);
    if (said?.events) {
      res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' });
      for await (const ev of said.events) res.write(talkPlay.line(ev));
      return res.end();
    }
    if (said) return json(said.json, said.status);
  }
  if (p === '/api/chat' && b?.probe === true) return json({ wordsFirst: false, wordsRoute: false, why: 'off' });
  if (p === '/api/chat') {
    state.chatCalls += 1;
    state.lastChat = b;
    // #223: a request that names a model (`routing` 'manual') is answered by that model, and the reply text says which two fields arrived, so a test can read them.
    // As the server (noevia#4663): a model the account's program does not list is refused before anything is sent to it.
    const pickedRow = signIns && typeof b.source === 'string' && b.source.startsWith('cli:') ? b.source.slice(4) : '';
    if (pickedRow && b.model !== pickedRow && !(signIns.accounts?.[pickedRow === 'gemini-cli' ? 'agy' : pickedRow.replace(/-cli$/, '')]?.models || []).some((x) => x.id === b.model)) return json({ error: 'The model chosen for this chat is not available.', code: 'chat_model_unavailable' }, 409);
    const choiceNote = PER_CHAT_MODEL && (b.routing !== undefined || b.model !== undefined) ? ` [routing=${b.routing ?? '-'} model=${b.model ?? '-'}${b.role !== undefined ? ` role=${b.role}` : ''}]` : '';
    const choiceModel = PER_CHAT_MODEL && b.routing === 'manual' && typeof b.model === 'string' ? b.model : undefined;
    // C15 Compact: the chat's memory reads lower afterwards.
    if (b.compactOnly) { state.ctxUsed = 3000; engineState.shortened = true; res.writeHead(200, { 'content-type': 'text/event-stream' }); res.write(`data: ${JSON.stringify({ type: 'status', text: 'Compacting' })}\n\n`); await new Promise((r) => setTimeout(r, 500)); res.write(`data: ${JSON.stringify({ type: 'done' })}\n\n`); return res.end(); }
    // C27 Task: start a synthetic code task that waits for permission.
    if (b.mode === 'cowork') { // the server's code-task mode value (rename pending server-side)
      const pr = state.projects.find((x) => x.id === b.projectId);
      if (!pr) return json({ error: 'No such project.' }, 404);
      const id = `qa-tc${state.codeTasks.length + 1}`;
      state.codeTasks.push({ id, projectId: pr.id, projectName: pr.name, title: String(b.message).slice(0, 60), status: 'waiting_approval', stage: 'edit', updatedAt: Date.now(), approvalAction: 'edit files', branch: 'task/qa-synthetic' });
      return json({ task: { taskId: id, branch: 'task/qa-synthetic', repository: b.repository } });
    }
    // QA_ROLES_STALE=1 (#3505, noevia-rs PR 757 `stale_roles_body`): no served chat model can stand in for the gone roles, so the chat answers 409 with the code and the gone
    // roles. QA_ROLES_STALE=old answers the same 409 as an older server did: the English sentence only, no code.
    if (process.env.QA_ROLES_STALE) {
      const text = 'Auto routing uses models that are no longer installed: Fast (Synthetic-Gone-A), Smart (Synthetic-Gone-B). Choose new ones in Settings → Models & routing.';
      return json(process.env.QA_ROLES_STALE === 'old' ? { error: text } : { error: text, code: 'auto_roles_stale', missing: [{ role: 'fast', model: 'Synthetic-Gone-A' }, { role: 'smart', model: 'Synthetic-Gone-B' }] }, 409);
    }
    // Generative UI (B6): an answer to a card is checked, then answered as the next turn. With the switch off it is an ordinary message.
    if (GENUI && b.uiAnswer !== undefined) {
      const forced = genuiState.refuseNext || process.env.QA_GENUI_REFUSE || null;
      genuiState.refuseNext = null;
      if (forced === 'drop') { req.socket.destroy(); return; }
      const why = GENUI_REFUSALS[forced] ? forced : genuiCheck(b.chatId, b.uiAnswer);
      if (why) { const [status, code, error] = GENUI_REFUSALS[why]; return json({ error, code }, status); }
      genuiState.answered.add(b.uiAnswer.uiId);
      genuiState.answers.push({ chatId: b.chatId, message: b.message, uiAnswer: b.uiAnswer });
      return streamReply(res, `Thanks, I have your answer (${b.uiAnswer.event}).`, {});
    }
    if (ENGINE) return streamEngine(res, b);
    const msg = String(b.message || '');
    if (Number(process.env.QA_REFUSE_LONG) && msg.length > Number(process.env.QA_REFUSE_LONG)) {
      res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store' });
      res.write(`data: ${JSON.stringify({ type: 'meta', model: 'Synthetic-27B' })}\n\n`);
      res.write(`data: ${JSON.stringify({ type: 'error', code: 'message_too_long', text: 'This message is too long for the loaded model: it is about 200,000 tokens, and Synthetic-27B has a 10,000-token context. Shorten or split the message, or choose a model with more context. No inference call was made.' })}\n\n`);
      return res.end();
    }
    // web#301: a turn that asks to be kept, answered as QA_DETACH says.
    const asked = req.headers['x-noevia-detach'] === '1' && typeof b.chatId === 'string' && b.chatId && detach.mode !== 'off';
    const kept = asked ? { kept: detach.mode === 'kept', chatId: b.chatId, message: msg } : null;
    if (msg.includes('longreply')) return streamReply(res, LONG_REPLY, { slow: true, detach: kept });
    if (msg.includes('keptcard') && kept?.kept) return streamKeptCard(res, kept);
    const uiKind = /^\/ui ([\w-]+)( untrusted)?/.exec(msg);
    if (uiKind && UI_FIXTURES[uiKind[1]]) {
      const spec = UI_FIXTURES[uiKind[1]];
      const uiId = `ui_${crypto.randomBytes(16).toString('base64url')}`;
      genuiState.cards.set(uiId, { chatId: b.chatId, spec });
      const untrusted = !!uiKind[2];
      const holdFor = uiKind[1] === 'confirm-tool' ? `qa-gu-ap${state.chatCalls}` : undefined;
      return streamReply(res, `Here is the ${uiKind[1]} card.`, { tool: untrusted, holdFor, ui: { uiId, v: 1, spec, fallback: genuiFallback(spec), index: holdFor || untrusted ? 1 : 0, ...(untrusted ? { untrusted: true } : {}) } });
    }
    if (HARNESSES_ON && msg.includes('cloud-answer')) return streamReply(res, 'A synthetic reply that a cloud account answered.', { answeredBy: { kind: 'cloud', label: 'QA cloud account' } });
    if (HARNESSES_ON && msg.includes('busy-lane')) return streamReply(res, 'A synthetic reply from the quick lane while the usual one was busy.', { overflow: { busyWith: 'image_gen', label: 'QA quick lane' } });
    // A53: "QA steps" streams made-up steps with times between them, "QA steps diary" one with the Diary, "QA steps many" twenty-two quick ones.
    if (msg.startsWith('QA engine')) return streamEngineStates(res, msg.slice('QA engine'.length).trim());
    if (msg.startsWith('QA steps')) return streamSteps(res, msg.slice('QA steps'.length).trim());
    if (msg.includes('web343') && process.env.QA_WEB_OFF_REFUSE === '1') return streamReply(res, b.webMode === 'off' ? 'Web search is off, so I could not look that up.' : 'The rovers are still exploring.', { web343: b.webMode === 'off' ? 'off' : 'on' });
    if (msg.includes('web307')) return streamReply(res, 'Node.js 26 is the current LTS line.', { web307: msg.includes('prefetch') ? 'prefetch' : 'public' });
    if (msg.includes('review-events')) return streamReply(res, 'A reply with its routing and scope lines.', { review: true });
    if (msg.includes('markdown')) return streamReply(res, MD_REPLY, { md: true, slow: true });
    if (msg.includes('cut')) return streamReply(res, 'This synthetic reply is cut off before', { cut: true });
    if (STEER_QUEUE && msg.includes('holdstream')) return streamReply(res, 'Working on your synthetic request', { holdStream: String(b.chatId || 'default') });
    if (msg.includes('slow')) return streamReply(res, 'A slow synthetic reply that keeps going so Stop can be pressed while it streams word by word for a while yet', { slow: true, detach: kept });
    if (Array.isArray(b.turnImageIds) && b.turnImageIds.length) return streamReply(res, `I can see ${b.turnImageIds.length} attached ${b.turnImageIds.length === 1 ? 'picture' : 'pictures'}.`, {});
    // A project answered by a signed-in subscription says so on the reply, as the server does.
    const inProject = state.projects.find((x) => x.id === b.projectId || x.id === b.spaceId || (x.chats || []).some((c) => c.id === b.chatId));
    const subscription = inProject?.provider === 'claude-cli' ? 'Claude' : undefined;
    return streamReply(res, `Synthetic reply ${state.chatCalls} to: ${msg.slice(0, 60)}${choiceNote}`, { model: choiceModel || subscription, brainOff: typeof choiceModel === 'string' && choiceModel.startsWith('provider:'), tool: msg.includes('tool'), title: b.history?.length ? undefined : 'QA V2 generated title', detach: kept });
  }
  // noevia-rs#924: QA_WEB_SAVED=1 puts web search in the QA project's saved tools list (an `active` box), (the Tools sheet does not need it any more; kept for the permitted-list shape).
  // Every chat body (with its `webMode`) is kept in state.lastChat and read back at /api/qa-last-chat.
  if (p === '/api/toolboxes/permitted') return json({ mode: 'chat', boxes: [{ id: 'diary', label: 'Diary', description: 'Read and write your diary', source: 'builtin', inApp: true, state: 'available', reason: null, active: false, personal: true, tools: [{ name: 'diary_read', description: 'Read', write: false, permission: 'allowed', reason: null }] }, { id: 'web-search', label: 'Web search', description: 'Search the web', source: 'builtin', inApp: true, state: 'available', reason: null, active: process.env.QA_WEB_SAVED === '1' && url.searchParams.get('projectId') === 'proj-qa1', tools: [{ name: 'web_search', description: 'Search', write: false, permission: 'allowed', reason: null }] }, { id: 'project-docs', label: 'Project documents', description: 'Search and read the documents in a project', source: 'builtin', inApp: true, state: 'available', reason: null, active: true, tools: [{ name: 'project_docs_search', description: 'Search', write: false, permission: 'allowed', reason: null }] }, { id: 'nextcloud-files', label: 'Nextcloud files', description: 'Read and write files', source: 'builtin', inApp: true, state: 'available', reason: null, active: true, personal: true, tools: [{ name: 'files_write', description: 'Write', write: true, permission: 'needs-approval', reason: null }] }, { id: 'drive', label: 'Google Drive', description: 'x', source: 'mcp', state: 'unavailable', reason: 'Not connected', active: false, tools: [] }] });
  if (p === '/api/qa-last-chat') return json(state.lastChat);
  if (p === '/api/qa-release-stream' && req.method === 'POST') {
    const targetId = typeof b.chatId === 'string' && b.chatId ? b.chatId : [...steerQueueState.heldStreams.keys()][0];
    const held = targetId ? steerQueueState.heldStreams.get(targetId) : null;
    if (!held) return json({ released: false });
    steerQueueState.heldStreams.delete(targetId);
    held.send({ type: 'delta', text: ' — finished.' });
    held.send({ type: 'done', model: held.model });
    held.res.end();
    return json({ released: true, chatId: targetId });
  }
  if (p === '/api/qa-steer-queue-log') {
    const queues = {};
    for (const [k, v] of steerQueueState.queues.entries()) queues[k] = v;
    return json({
      log: steerQueueState.log,
      queues,
      held: [...steerQueueState.heldStreams.keys()],
      ownedSessions: [...steerQueueState.ownedSessions],
      activeRuns: Object.fromEntries(steerQueueState.activeRuns),
    });
  }
  if (p === '/api/qa-hermes-session' && req.method === 'POST') {
    const sid = typeof b.sessionId === 'string' && /^[A-Za-z0-9._-]{1,128}$/.test(b.sessionId)
      ? b.sessionId
      : `sess_qa_${++steerQueueState.seq}`;
    steerQueueState.ownedSessions.add(sid);
    if (!steerQueueState.queues.has(sid)) steerQueueState.queues.set(sid, []);
    if (typeof b.activeRunId === 'string' && b.activeRunId) steerQueueState.activeRuns.set(sid, b.activeRunId);
    else if (b.activeRunId === null) steerQueueState.activeRuns.delete(sid);
    return json({ session_id: sid, active_run_id: steerQueueState.activeRuns.get(sid) || null });
  }
  if (p.startsWith('/hermes/api/sessions/')) {
    if (!STEER_QUEUE) return json({ error: 'not_found', code: 'not_found' }, 404);
    const tail = p.slice('/hermes/api/sessions/'.length);
    const segs = tail.split('/');
    const sid = segs[0];
    // Match crates/hermes-gateway/src/gateway.rs: reject unowned or unknown session IDs with 404.
    if (!/^[A-Za-z0-9._-]{1,128}$/.test(sid) || sid === '.' || sid === '..' || !steerQueueState.ownedSessions.has(sid)) {
      return json({ error: 'not_found' }, 404);
    }
    const qList = () => {
      if (!steerQueueState.queues.has(sid)) steerQueueState.queues.set(sid, []);
      return steerQueueState.queues.get(sid);
    };
    const reindex = (list) => list.forEach((it, idx) => { it.position = idx; });
    steerQueueState.log.push({ at: Date.now(), method: req.method, path: p, csrf: req.headers['x-csrf-token'] || null, body: b });
    if (segs.length === 2 && segs[1] === 'steer' && req.method === 'POST') {
      const text = typeof b.text === 'string' ? b.text.trim() : '';
      if (!text) return json({ error: 'empty_text' }, 400);
      const activeRun = steerQueueState.activeRuns.get(sid) || null;
      if (!activeRun && b.if_idle === 'reject') return json({ error: 'no_active_run' }, 409);
      const runId = activeRun || `run_qa_${++steerQueueState.seq}`;
      const mode = activeRun ? 'steered' : 'started';
      return json({ object: 'hermes.session.steer', session_id: sid, run_id: runId, mode, accepted: true }, activeRun ? 200 : 202);
    }
    if (segs.length === 2 && segs[1] === 'queue') {
      const list = qList();
      if (req.method === 'GET') {
        return json({ object: 'hermes.session.queue', session_id: sid, active_run_id: steerQueueState.activeRuns.get(sid) || null, items: list });
      }
      if (req.method === 'POST') {
        const text = typeof b.text === 'string' ? b.text.trim() : '';
        if (!text) return json({ error: 'empty_text' }, 400);
        if (list.length >= 32) return json({ error: 'queue_full' }, 409);
        steerQueueState.seq += 1;
        const item = { id: `q_${steerQueueState.seq.toString(16).padStart(32, '0')}`, text, position: list.length, created_at_ms: Date.now(), updated_at_ms: Date.now() };
        list.push(item);
        return json({ object: 'hermes.session.queue.item', session_id: sid, item, queue_len: list.length }, 201);
      }
      if (req.method === 'PATCH') {
        const ord = Array.isArray(b.order) ? b.order : [];
        if (ord.length !== list.length) return json({ error: 'queue_order_mismatch' }, 409);
        const byId = new Map(list.map((it) => [it.id, it]));
        const next = [];
        for (const id of ord) { if (!byId.has(id)) return json({ error: 'queue_order_mismatch' }, 409); next.push(byId.get(id)); }
        reindex(next);
        steerQueueState.queues.set(sid, next);
        return json({ object: 'hermes.session.queue', session_id: sid, active_run_id: steerQueueState.activeRuns.get(sid) || null, items: next });
      }
      if (req.method === 'DELETE') {
        const removed = list.length;
        steerQueueState.queues.set(sid, []);
        return json({ object: 'hermes.session.queue.cleared', session_id: sid, removed });
      }
    }
    if (segs.length === 3 && segs[1] === 'queue' && segs[2] === 'drain' && req.method === 'POST') {
      const activeRun = steerQueueState.activeRuns.get(sid) || null;
      if (activeRun) return json({ error: 'session_busy', active_run_id: activeRun }, 409);
      const list = qList();
      const head = list.shift() || null;
      reindex(list);
      if (!head) return json({ object: 'hermes.session.queue.drained', session_id: sid, drained: false });
      return json({ object: 'hermes.session.queue.drained', session_id: sid, item_id: head.id, run_id: `run_qa_drain_${++steerQueueState.seq}`, drained: true }, 202);
    }
    if (segs.length >= 3 && segs[1] === 'queue' && /^q_[0-9a-f]{32}$/.test(segs[2])) {
      const list = qList();
      const idx = list.findIndex((it) => it.id === segs[2]);
      if (idx < 0) return json({ error: 'not_found' }, 404);
      if (segs.length === 4 && segs[3] === 'promote' && req.method === 'POST') {
        const activeRun = steerQueueState.activeRuns.get(sid) || null;
        if (!activeRun && b.if_idle === 'reject') return json({ error: 'no_active_run' }, 409);
        const [item] = list.splice(idx, 1);
        reindex(list);
        const runId = activeRun || `run_qa_${++steerQueueState.seq}`;
        const mode = activeRun ? 'steered' : 'started';
        return json({ object: 'hermes.session.queue.promoted', session_id: sid, item_id: item.id, run_id: runId, mode, accepted: true }, activeRun ? 200 : 202);
      }
      if (segs.length === 3 && req.method === 'PATCH') {
        if (typeof b.text === 'string' && b.text.trim()) list[idx].text = b.text.trim();
        list[idx].updated_at_ms = Date.now();
        return json({ object: 'hermes.session.queue.item', session_id: sid, item: list[idx] });
      }
      if (segs.length === 3 && req.method === 'DELETE') {
        list.splice(idx, 1);
        reindex(list);
        return json({ object: 'hermes.session.queue.deleted', session_id: sid, id: segs[2], deleted: true });
      }
    }
    return json({ error: 'not_found' }, 404);
  }
  if (p === '/api/qa-genui') {
    if (req.method === 'POST') { genuiState.refuseNext = ['used', 'stale', 'invalid', 'forbidden', 'drop'].includes(b.refuseNext) ? b.refuseNext : null; return json({ refuseNext: genuiState.refuseNext }); }
    return json({ answers: genuiState.answers, refuseNext: genuiState.refuseNext });
  }
  // Review B3: the project's linked folders are read again (QA_SYNC=1 gives the QA project one linked folder); every call is counted.
  const syncRoute = /^\/api\/projects\/([^/]+)\/sources\/sync$/.exec(p);
  if (syncRoute && req.method === 'POST') { state.syncCalls = (state.syncCalls || 0) + 1; return json({ files: [], skipped: [] }); }
  if (p === '/api/qa-sync-count') return json({ count: state.syncCalls || 0 });
  // Review B4: classic's saved appearance for the account (QA_APPEARANCE=light|dark|system), else nothing saved.
  if (p === '/api/profile/appearance') {
    if (req.method === 'GET') {
      state.appearanceCalls = (state.appearanceCalls || 0) + 1;
      if (state.appearance !== undefined) return json(state.appearance);
      return process.env.QA_APPEARANCE ? json({ theme: process.env.QA_APPEARANCE, light: 'warm', dark: 'cool' }) : json(null);
    }
    if (req.method === 'PUT') {
      const themes = ['light', 'dark', 'system'];
      const palettes = ['warm', 'cool', 'neutral', 'sage', 'iris'];
      if (!b || !themes.includes(b.theme) || !palettes.includes(b.light) || !palettes.includes(b.dark)) {
        return json({ error: 'Choose a valid mode and a palette for both light and dark.' }, 400);
      }
      state.appearance = { theme: b.theme, light: b.light, dark: b.dark };
      return json(state.appearance);
    }
    return json({ error: 'method not allowed' }, 405);
  }
  if (p === '/api/qa-appearance-count') return json({ count: state.appearanceCalls || 0 });
  // Brain memory switches (PB71): each account's own record; a PUT changes only the keys it names and answers the whole record.
  if (MEMORY_SETTINGS && p === '/api/memory/settings') {
    const rec = (state.brainMemory = state.brainMemory || {});
    const mineB = (rec[USER.username] = rec[USER.username] || { master: false, paused: false, chats: false, projects: false, agents: false, cloudOk: false, diary: false, brainContextChars: 12000, projectSettings: {} });
    if (req.method === 'PUT') { for (const k of ['master', 'paused', 'chats', 'projects', 'agents', 'cloudOk', 'diary']) if (typeof b[k] === 'boolean') mineB[k] = b[k]; }
    return json(mineB);
  }
  // G3 Memory: the signed-in person's own lines (both accounts, never an admin route).
  const mine = (state.mine[USER.username] = state.mine[USER.username] || { memories: ['QA lives in Oslo', 'QA prefers metric units'], useProjectMemories: true });
  if (p === '/api/account/memory') {
    if (req.method === 'PUT') {
      if (process.env.QA_FAIL_ACCOUNT) return json({ error: 'The server could not save that.' }, 500);
      if (!Array.isArray(b.memories) || b.memories.length > 50 || b.memories.some((x) => typeof x !== 'string' || x.length > 300)) return json({ error: 'Memory holds up to 50 lines of 300 characters.' }, 400);
      mine.memories = b.memories; mine.useProjectMemories = b.useProjectMemories !== false;
    }
    return json({ memories: mine.memories, useProjectMemories: mine.useProjectMemories, updatedAt: now, maxItems: 50, maxItemChars: 300 });
  }
  // G2 Assistant and style: the person's answer style, reply language and custom instructions.
  const style = (mine.instructions = mine.instructions || { text: 'Prefer metric units.', style: 'concise', advanced: { length: 'auto', tone: 'auto', formatting: 'auto', emoji: 'none' }, language: '' });
  if (p === '/api/account/instructions') {
    if (req.method === 'PUT') {
      if (process.env.QA_FAIL_ACCOUNT) return json({ error: 'The server could not save that.' }, 500);
      if (typeof b.text !== 'string' || b.text.length > 4000) return json({ error: 'Custom instructions can be up to 4000 characters.' }, 400);
      Object.assign(style, { text: b.text.trim(), style: ['concise', 'detailed'].includes(b.style) ? b.style : 'default', advanced: { ...style.advanced, ...(b.advanced || {}) }, language: String(b.language || '').trim() });
    }
    return json({ ...style, maxChars: 4000, updatedAt: now });
  }
  // G5 Your data: retention (off by default; the server counts what would go and refuses a bigger sweep than the person confirmed), export (a ZIP) and import (adds chats, skips ones already here). Synthetic.
  const oldChats = (days) => [...state.freeChats.map((c) => ({ c, list: null })), ...state.projects.flatMap((pr) => pr.chats.map((c) => ({ c, list: pr })))].filter(({ c }) => !c.pinned && now - (c.updatedAt || 0) > days * 86400000);
  if (p === '/api/account/retention') {
    if (req.method === 'PUT') {
      if (process.env.QA_FAIL_ACCOUNT) return json({ error: 'The server could not save that.' }, 500);
      const days = Number(b.days) || 0;
      const going = days ? oldChats(days) : [];
      if (going.length > (Number(b.confirmDeletes) || 0)) return json({ error: `${going.length} chats would be deleted, more than you confirmed. Check the count and try again.` }, 409);
      for (const { c, list } of going) { if (list) list.chats = list.chats.filter((x) => x !== c); else state.freeChats = state.freeChats.filter((x) => x !== c); }
      mine.retentionDays = days;
      return json({ days, deleted: going.length });
    }
    return json({ days: mine.retentionDays || 0, periods: [30, 90, 365], preview: { 30: oldChats(30).length, 90: oldChats(90).length, 365: oldChats(365).length } });
  }
  if (p === '/api/export/conversations') {
    const all = [...state.freeChats, ...state.projects.flatMap((pr) => pr.chats)].map((c) => ({ id: c.id, title: c.title, updatedAt: c.updatedAt, messages: state.history[c.id] || [] }));
    res.writeHead(200, { 'content-type': 'application/zip', 'content-disposition': 'attachment; filename="noevia-conversations-qa.zip"' });
    return res.end(zipStored('conversations.json', JSON.stringify({ conversations: all })));
  }
  if (p === '/api/import/conversations' && req.method === 'POST') {
    const list = Array.isArray(b) ? b : Array.isArray(b.conversations) ? b.conversations : null;
    if (!list) return json({ error: 'That file is not a Noevia conversations export.' }, 400);
    const have = new Set([...state.freeChats, ...state.projects.flatMap((pr) => pr.chats)].map((c) => c.id));
    let imported = 0; const skipped = [];
    for (const c of list) {
      if (!c || typeof c.id !== 'string') { skipped.push({ reason: 'not a chat' }); continue; }
      if (have.has(c.id)) { skipped.push({ id: c.id, reason: 'already in this account' }); continue; }
      state.freeChats.unshift({ id: c.id, title: c.title || 'Imported chat', preview: '', updatedAt: c.updatedAt || now }); have.add(c.id); imported += 1;
    }
    return json({ imported, skipped, projectsCreated: 0 });
  }
  if (p === '/api/account/preferences') { if (req.method === 'PUT') { if (b.sendKey) state.prefs.sendKey = b.sendKey; if (typeof b.locale === 'string') state.prefs.locale = b.locale; if (b.notifications) Object.assign(state.prefs.notifications, b.notifications); if (Array.isArray(b.setupDone)) state.prefs.setupDone = b.setupDone; if (b.tools && typeof b.tools === 'object') { for (const k of ['personal', 'off']) if (Array.isArray(b.tools[k])) state.prefs.tools[k] = b.tools[k].filter((x) => typeof x === 'string'); } } return json({ ...state.prefs, updatedAt: null }); }
  // ── D8 research, D10 browser, D11 skills, D9 code (see the header: QA_RESEARCH, QA_BROWSER, QA_SKILLS, QA_CODE, QA_PIPELINE) ──
  if ((m = /^\/api\/projects\/proj-qa1\/research(?:\/(plan|[^/]+\/(?:cancel|save)))?$/.exec(p))) {
    if (!['1', 'fail', 'unavailable'].includes(RESEARCH)) return json({ error: 'Not found.' }, 404);
    if (RESEARCH === 'fail') return json({ error: 'boom' }, 500);
    const R = state.research; const pr = state.projects[0];
    const tick = () => {
      for (const j of R.jobs) {
        if (j.status !== 'running') continue;
        const s = (Date.now() - j.startedAt) / 3000;
        if (s >= 3) { j.status = 'completed'; j.checkpoint = null; j.artifacts = [`research-${j.id}.md`]; j.canSavePartial = false; j.result = { question: j.plan.question, partial: false, sections: 3, questions: 3, citationValidity: 0.92, citations: 9, webCalls: 14, sources: 9, markdown: `# ${j.plan.question}\n\nSynthetic report. Restic and Borg both work well on Unraid [1].\n\n## Sources\n\n1. https://example.invalid/backup-notes` }; if (!pr.files.some((f) => f.name === j.artifacts[0])) pr.files.push({ name: j.artifacts[0], chars: 2400 }); }
        else { j.checkpoint = { step: Math.floor(s), question: j.plan.subQuestions[Math.floor(s)] || '' }; }
      }
    };
    if (m[1] === 'plan') return json({ subQuestions: ['Which backup tools work with Unraid?', 'Which of them are free and open?', 'How do they handle a full restore?'] });
    if (m[1] && /cancel$/.test(m[1])) { const j = R.jobs.find((x) => m[1].startsWith(x.id)); if (!j) return json({ error: 'gone' }, 404); j.status = 'cancelled'; j.canSavePartial = (j.checkpoint?.step ?? 0) >= 1; return json(j); }
    if (m[1] && /save$/.test(m[1])) { const j = R.jobs.find((x) => m[1].startsWith(x.id)); if (!j || !j.canSavePartial) return json({ error: 'Nothing to save.' }, 409); j.status = 'completed'; j.canSavePartial = false; j.artifacts = [`research-${j.id}-partial.md`]; j.result = { question: j.plan.question, partial: true, sections: 1, questions: 3, citationValidity: 1, citations: 3, webCalls: 5, sources: 3, markdown: `# ${j.plan.question}\n\nPartial report: only the first question was answered.` }; pr.files.push({ name: j.artifacts[0], chars: 900 }); return json(j); }
    if (req.method === 'POST') {
      if (process.env.QA_FAIL_RESEARCH === '1') return json({ error: 'Stub: HTTP 500 /api/projects/proj-qa1/research' }, 500);
      tick();
      if (R.jobs.some((j) => j.status === 'running')) return json({ error: 'A job is already running.' }, 409);
      const j = { id: `rj${R.jobs.length + 1}`, status: 'running', stage: 'Reading', startedAt: Date.now(), createdAt: Date.now(), updatedAt: Date.now(), error: null, checkpoint: { step: 0, question: '' }, artifacts: [], result: null, canSavePartial: false,
        plan: { status: b.plan, question: b.question, subQuestions: b.subQuestions && b.subQuestions.length ? b.subQuestions : ['Which backup tools work with Unraid?', 'Which of them are free and open?', 'How do they handle a full restore?'] } };
      R.jobs.unshift(j); return json(j);
    }
    tick();
    return json({ budget: { maxWebCalls: 40, maxMs: 600000, resultsPerQuery: 5 }, available: RESEARCH !== 'unavailable', reason: RESEARCH === 'unavailable' ? 'No web search is set up on this server.' : null, jobs: R.jobs });
  }
  if ((m = /^\/api\/projects\/proj-qa1\/browser(?:\/(qb\d+)\/(approve|cancel))?$/.exec(p))) {
    if (!['1', 'noproxy', 'down'].includes(BROWSER)) return json({ error: 'Not found.' }, 404);
    const B = state.browser;
    const view = (t) => {
      if (t.status === 'running' && t.phase === 'ask' && Date.now() - t.at > 3000) { t.status = 'waiting_approval'; }
      if (t.status === 'running' && t.phase === 'finish' && Date.now() - t.at > 3000) { t.status = 'completed'; }
      return { id: t.id, status: t.status, stage: null, error: null, createdAt: t.at, updatedAt: Date.now(), domains: t.domains, capabilities: [], steps: [],
        approval: t.status === 'waiting_approval' ? { id: 'bap-' + t.id, action: 'submit', reason: 'The page wants to send the order form.', origin: 'https://' + t.domains[0], element: { tag: 'button', type: 'submit', role: 'button', name: 'Place order', text: 'Place order' }, url: null, typed: '••••••••', file: null, screenshotOmitted: true, screenshotOmissionReason: 'The page is on a login form, so no picture is kept.' } : null, result: null };
    };
    if (m[1]) {
      const t = B.tasks.find((x) => x.id === m[1]); if (!t) return json({ error: 'gone' }, 404);
      if (m[2] === 'approve') { if (b.approvalId !== 'bap-' + t.id) return json({ error: 'gone' }, 409); t.phase = 'finish'; t.status = 'running'; t.at = Date.now(); return json({ ok: true }); }
      t.status = 'cancelled'; return json(view(t));
    }
    if (req.method === 'POST') {
      if (BROWSER !== '1') return json({ error: 'No proxy.' }, 409);
      if (B.tasks.some((t) => ['running', 'waiting_approval'].includes(t.status))) return json({ error: 'busy' }, 409);
      B.tasks.unshift({ id: `qb${B.tasks.length + 1}`, status: 'running', phase: 'ask', at: Date.now(), domains: b.domains }); return json({ taskId: B.tasks[0].id, domains: b.domains });
    }
    return json({ capabilities: [], network: BROWSER === '1', networkState: BROWSER === '1' ? 'ready' : BROWSER === 'down' ? 'unavailable' : 'unconfigured', tasks: B.tasks.map(view) });
  }
  if ((m = /^\/api\/projects\/proj-qa1\/instruction-skills$/.exec(p))) {
    if (process.env.QA_SKILLS !== '1') return json({ skills: [] });
    if (req.method === 'PUT') {
      if (process.env.QA_SKILLS_CONFLICT === '1' && !state.skillsConflictDone) { state.skillsConflictDone = true; const k = state.skills.find((x) => x.file === b.file); if (k) { k.hash = 'f0e1d2c3b4a5968778695a4b3c2d1e0f'; k.status = 'updated'; k.content = 'Plan the week. NEW: also add a shopping list.'; } return json({ error: 'The file changed.' }, 409); }
      const k = state.skills.find((x) => x.file === b.file && x.hash === b.hash); if (!k) return json({ error: 'The file changed.' }, 409);
      k.status = b.enabled ? 'enabled' : 'disabled'; state.projects[0].updatedAt = Date.now(); return json({ skills: state.skills });
    }
    return json({ skills: state.skills });
  }
  const CODE_STATE = () => ({ repositories: [{ id: 'qa-api' }, { id: 'qa-web' }], capabilities: ['read_repository', 'edit_file', 'execute_command', 'install_dependency', 'network', 'delete', 'git_push'], defaultCapabilities: ['read_repository', 'edit_file'], harnesses: [{ id: 'pi', label: 'pi', version: '0.87.0' }],
    promptPreparation: [{ id: 'direct', label: 'Direct', available: true, reason: 'x' }, { id: 'planner', label: 'Planner', available: true, reason: 'y' }], sandboxed: true, network: true, networkState: 'ready', tasks: state.codeTasks.map(codeTaskView).concat(process.env.QA_PIPELINE === '1' ? [pipelineView()] : []) });
  const codeTaskView = (t) => ({ id: t.id, status: t.status, stage: t.stage || null, error: null, createdAt: t.updatedAt - 90000, updatedAt: t.updatedAt, task: t.title || null, branch: t.branch || null, steps: [{ id: 's1', title: 'Read the repository', status: 'done' }, { id: 's2', title: 'Plan the change', status: 'done' }], assistantOutput: { text: 'I read the code and plan to edit notes.md.', truncated: false }, capabilities: ['read_repository', 'edit_file'], plan: null, meta: null, result: null,
    approval: t.status === 'waiting_approval' ? { id: 'ap-' + t.id, action: 'edit_file', title: 'Write notes.md', kind: 'write', command: '', paths: ['notes.md'], reason: 'The task wants to save its notes.', arguments: {}, diff: { path: 'notes.md', oldText: null, newText: 'hello from QA' } } : null });
  const pipelineView = () => {
    const P = state.pipeline; const t0 = Date.now() - 600000; const tests = { passed: true, exitCode: 0, signal: null, timedOut: false, headSha: '2222222cccc4444', durationMs: 5400, tail: '12 passing\n0 failing', truncated: false };
    const findings = [{ severity: 'minor', file: 'src/login.js', message: 'The new name is easy to confuse with the old one.' }, { severity: 'note', message: 'A short test for the empty password case would help.' }];
    const audit = { revision: 2, headSha: '2222222cccc4444', overall: 'complete', checks: [{ name: 'tests-measured', status: 'pass' }, { name: 'review-bound', status: 'pass' }, { name: 'nothing-unresolved', status: 'pass' }], writeUp: { summary: 'Every check passes for the reviewed commit.', gaps: [], evidence: [{ source: 'npm test', note: '12 passing' }] } };
    return { id: 'qa-pipe', status: P.status, stage: null, error: null, createdAt: t0, updatedAt: Date.now() - 20000, task: 'Fix the login bug', branch: 'task/fix-login', capabilities: ['read_repository', 'edit_file', 'execute_command'], steps: [], plan: null, assistantOutput: { text: 'I fixed the check and the tests pass.', truncated: false }, meta: { harness: 'pi', harnessVersion: '0.87.0', protocolVersion: 1, usage: { input: 9000, output: 2100, total: 11100 }, context: { used: 11100, size: 65536, percent: 17 }, commands: 6, failedCommands: 1, messageChunks: 4, limitations: ['The assistant did not report its cost.'] }, identityHash: null,
      lifecycle: P.status === 'completed' ? 'merged' : 'reviewing', revision: { n: 2, headSha: '2222222cccc4444', planHash: 'hhhhhhhhhhhhhhhhhh', at: t0 + 420000 },
      stages: [{ from: null, to: 'planned', revision: 1, at: t0 }, { from: 'planned', to: 'implementing', revision: 1, at: t0 + 60000 }, { from: 'implementing', to: 'verifying', revision: 1, at: t0 + 240000 }, { from: 'verifying', to: 'reviewing', revision: 2, at: t0 + 420000 }].concat(P.status === 'completed' ? [{ from: 'reviewing', to: 'merged', revision: 2, at: Date.now() - 20000 }] : []),
      pipeline: { maxLoops: 3, merge: true, plan: { revision: 1, planHash: 'h', plan: { goal: 'Make the login check reject an empty password.', steps: [{ n: 1, do: 'Add a failing test for the empty password.', done_when: 'The test fails for the right reason.' }, { n: 2, do: 'Change the check so the test passes.', done_when: 'All tests pass.' }], constraints: ['Do not change the database.', 'Keep the change small.'] } },
        evidence: [{ revision: 1, headSha: '1111111aaaa3333', baseSha: '0000000bbbb2222', planHash: 'hhhhhhhhhhhhhhhhhh', tests: { passed: false, exitCode: 1, signal: null, timedOut: false, headSha: '1111111aaaa3333', durationMs: 3100, tail: '1 failing\n  empty password is accepted', truncated: false }, review: null, completeness: null },
          { revision: 2, headSha: '2222222cccc4444', baseSha: '0000000bbbb2222', planHash: 'hhhhhhhhhhhhhhhhhh', tests, review: { verdict: 'approve', summary: 'The change does what the plan says.', findings }, completeness: null }], audit },
      review: { status: 'completed', reviewer: 'planner', baseSha: '0000000bbbb2222', headSha: '2222222cccc4444', verdict: 'approve', summary: 'The change does what the plan says.', findings },
      result: P.status === 'completed' ? { pipeline: true, accepted: true, tools: 14, allowed: 9, refused: 1, denied: 0, review: { reviewed: true, verdict: 'approve', accepted: true, decision: 'accept', headSha: '2222222cccc4444' } } : null,
      approval: P.status === 'waiting_approval' ? { id: 'ap-qa-pipe', action: 'review_change', title: 'Accept the change', kind: 'review', command: '', paths: [], reason: '', arguments: { branch: 'task/fix-login', baseSha: '0000000bbbb2222', headSha: '2222222cccc4444', files: ['src/login.js', 'test/login.test.js'] }, diff: null,
        review: { status: 'completed', reviewer: 'planner', baseSha: '0000000bbbb2222', headSha: '2222222cccc4444', verdict: 'approve', summary: 'The change does what the plan says.', findings }, verdict: { verdict: 'approve', summary: 'The change does what the plan says.', findings: 2 }, audit, evidence: { revision: 2, headSha: '2222222cccc4444', planHash: 'hhhhhhhhhhhhhhhhhh', tests, completeness: null }, merge: { into: 'main', from: 'task/fix-login', to: '2222222cccc4444' }, mergeWithheld: null } : null };
  };
  const memberTasks = () => [{ id: 'qa-m1', status: 'waiting_approval', stage: 'edit', updatedAt: Date.now() - 30000, title: 'Tidy the readme', branch: 'task/tidy-readme' }, { id: 'qa-m2', status: 'completed', stage: null, updatedAt: Date.now() - 3600000, title: 'Rename the helper', branch: 'task/rename-helper' }].map(codeTaskView);
  if (p === '/api/qa-member-acts') return json({ count: state.memberActs || 0 });
  if (CODE_ON && USER.role !== 'admin' && /^\/api\/projects\/proj-qa1\/code(\/|$)/.test(p)) {
    if (!MEMBER_CODE || req.method !== 'GET') { if (req.method !== 'GET') state.memberActs = (state.memberActs || 0) + 1; return json({ error: 'Administrator required' }, 403); }
    if (p === '/api/projects/proj-qa1/code') return json({ ...CODE_STATE(), tasks: memberTasks() });
    const mt = memberTasks().find((x) => p === `/api/projects/proj-qa1/code/${x.id}`);
    return mt ? json(mt) : json({ error: 'not found' }, 404);
  }
  if (p === '/api/projects/proj-qa1/code' && req.method === 'GET') return CODE_ON ? json(CODE_STATE()) : json({ error: 'Not found.' }, 404);
  if (p === '/api/projects/proj-qa1/code' && req.method === 'POST') {
    if (!CODE_ON) return json({ error: 'Not found.' }, 404);
    const id = `qa-tc${state.codeTasks.length + 1}`;
    state.codeTasks.push({ id, projectId: 'proj-qa1', projectName: 'QA HomeLab', title: String(b.prompt || '').slice(0, 60), status: 'waiting_approval', stage: 'edit', updatedAt: Date.now(), approvalAction: 'edit_file', branch: 'task/qa-synthetic' });
    return json({ taskId: id, branch: 'task/qa-synthetic' });
  }
  if (p === '/api/projects/proj-qa1/code/qa-pipe' && process.env.QA_PIPELINE === '1') {
    const P = state.pipeline;
    if (req.method === 'POST' && p.endsWith('/approve')) return json({ ok: true });
    return json(pipelineView());
  }
  if (m = /^\/api\/projects\/proj-qa1\/code\/qa-pipe\/(approve|cancel)$/.exec(p)) {
    if (m[1] === 'approve') { if (b.approvalId !== 'ap-qa-pipe') return json({ error: 'gone' }, 409); state.decisions.push(b.decision); state.pipeline.status = b.decision === 'approve' ? 'completed' : 'cancelled'; return json({ ok: true }); }
    state.pipeline.status = 'cancelled'; return json(pipelineView());
  }
  const codeTask = /^\/api\/projects\/([^/]+)\/code\/([^/]+)(?:\/(approve|cancel))?$/.exec(p);
  if (codeTask) {
    const t = state.codeTasks.find((x) => x.id === codeTask[2]);
    if (!t) return json({ error: 'not found' }, 404);
    if (codeTask[3] === 'approve') { if (b.approvalId !== 'ap-' + t.id) return json({ error: 'gone' }, 409); state.decisions.push(b.decision); t.status = t.id.startsWith('qa-tc') ? 'completed' : 'running'; t.stage = null; t.approvalAction = null; return json({ ok: true }); }
    if (codeTask[3] === 'cancel') { if (t.id.startsWith('qa-tc')) { t.status = 'cancelled'; t.stage = null; return json({ id: t.id, status: 'cancelled', steps: [], capabilities: [], approval: null }); } state.codeTasks = state.codeTasks.filter((x) => x.id !== t.id); return json({ id: t.id, status: 'cancelled' }); }
    return json(codeTaskView(t));
  }
  if (p === '/api/health' && req.method === 'GET') return json({ inferenceUp: state.inferenceUp, lemonadeUp: state.inferenceUp, diaryUp: true, ragAvailable: true, retrieval: 'available' });
  // QA-only stub control (only active under QA_INFERENCE_DOWN=1; the real server has no /api/qa-health route).
  if (process.env.QA_INFERENCE_DOWN === '1' && p === '/api/qa-health' && req.method === 'POST') { if (typeof b.inferenceUp === 'boolean') state.inferenceUp = b.inferenceUp; return json({ inferenceUp: state.inferenceUp }); }
  if (p === '/api/stats') return json({ up: true, tokensPerSecond: ENGINE_VIEW ? Math.round((38.5 + 7 * Math.sin(Date.now() / 7000)) * 10) / 10 : 38.5, timeToFirstToken: 0.4, inputTokens: 120, outputTokens: 46, inputTokensTotal: 1200, outputTokensTotal: 460, requestCount: state.chatCalls, cpuPercent: 12, gpuPercent: 63, vramGb: ENGINE_VIEW ? 21.6 : 17.9, memoryGb: 21.4 });
  if (p === '/api/code/active') return json({ tasks: state.codeTasks, total: state.codeTasks.length });
  // The Code tab's list (a member's: their own two). Without QA_CODE it is not there, as on a server from before it.
  if (p === '/api/code/tasks' && CODE_ON && (USER.role === 'admin' || MEMBER_CODE)) {
    const rows = USER.role === 'admin' ? state.codeTasks : memberTasks().map((x) => ({ id: x.id, projectId: 'proj-qa1', projectName: 'QA HomeLab', title: x.task, status: x.status, stage: x.stage, updatedAt: x.updatedAt, approvalAction: x.approval?.action ?? null }));
    return json({ tasks: rows, total: rows.length });
  }
  if (p === '/api/code/tasks') return json({ error: 'Not found.' }, 404);
  if (p === '/api/models/capabilities' && req.method === 'GET') return json({ kind: 'llamacpp', enabled: true, admin: USER.role === 'admin', routing: true, load: true, unload: true, download: true, deleteCached: true, runtimeOptions: false, hardware: false, presets: true, autotune: true, modelManagement: USER.role === 'admin' });
  if (p === '/api/models/installed') return json(process.env.QA_NOMODEL === '1' ? [] : state.models);
  if (p === '/api/models/load' || p === '/api/models/unload') {
    if (USER.role !== 'admin') return json({ error: 'Administrator access is required.' }, 403);
    if (process.env.QA_FAIL_MODELS === '1') return json({ error: 'boom' }, 500);
    const mdl = state.models.find((x) => x.name === b.name);
    if (!mdl) return json({ error: 'No such model.' }, 404);
    if (p.endsWith('/unload') && process.env.QA_BUSY_UNLOAD === '1' && !b.force && mdl.name === 'Synthetic-27B') return json({ error: 'busy', code: 'model_in_use', canForce: true }, 409);
    await new Promise((r) => setTimeout(r, 400));
    mdl.loaded = p.endsWith('/load');
    return json({ ok: true });
  }
  if (p === '/api/models/delete' && req.method === 'POST') {
    if (USER.role !== 'admin') return json({ error: 'Administrator access is required.' }, 403);
    if (process.env.QA_FAIL_MODELS === '1') return json({ error: 'boom' }, 500);
    const mdl = state.models.find((x) => x.name === b.name);
    if (!mdl) return json({ error: 'No such model.' }, 404);
    if (mdl.sidecarProtected && process.env.QA_RELEASE === '1' && (state.releaseRefusals += 1) > 6) { state.models = state.models.filter((x) => x !== mdl); return json({ ok: true, rolesCleared: [] }); }
    if (mdl.sidecarProtected) return json({ error: 'in use', errorId: 'modelInUse' }, 409);
    state.models = state.models.filter((x) => x !== mdl);
    return json({ ok: true, rolesCleared: mdl.name === 'Synthetic-Flash' ? ['fast'] : [] });
  }
  if (p === '/api/model-manager/models' && req.method === 'GET') {
    if (USER.role !== 'admin') return json({ error: 'Administrator access is required.' }, 403);
    return json({ models: [], unregistered: [] });
  }
  if (p === '/api/model-manager/search/repo' && req.method === 'GET') {
    if (USER.role !== 'admin') return json({ error: 'Administrator access is required.' }, 403);
    const repo = url.searchParams.get('repo') || '';
    if (CATALOG && CATALOG_REPOS[repo]) return json({ repo, groups: CATALOG_REPOS[repo], gated: '' });
    return json(repo.toLowerCase() === state.hfRepo.repo.toLowerCase() ? state.hfRepo : { repo, groups: [], error: '404 Client Error' });
  }
  if (process.env.QA_MODEL_PLAN === '1' && USER.role === 'admin') {
    if (p === '/api/models/hardware') return json({ supported: true, devices: [{ index: 0, id: 'gpu0', vramTotalMib: 16384 }, { index: 1, id: 'gpu1', vramTotalMib: 16384 }], ram: { totalMib: 62976, availableMib: 41000, usableForModelsMib: 40960 }, budgetGib: 72, modes: ['single-gpu', 'all-gpus'] });
    if (p === '/api/models/plan' && req.method === 'POST') {
      const group = (CATALOG_REPOS[b.repo] || []).find((g) => g.files[0].path === b.file);
      if (!group || !(group.bytes > 0)) return json({ error: 'That file is not in the repository.' }, 404);
      const weights = Math.round(group.bytes / 1048576); const kv = 2048; const cards = b.mode === 'all-gpus' ? 2 : 1; const room = cards * 14700; const need = weights + kv;
      const fits = need <= room + 40960;
      return json({ repo: b.repo, file: b.file, mode: b.mode, fits, problem: fits ? null : 'The weights are larger than the graphics memory and the RAM kept for models together.',
        devices: cards === 2 ? [0, 1] : [0], keptFree: cards === 2 ? [] : [1], estimate: { gpuMib: Math.min(need, room), ramMib: Math.max(0, need - room), weightsMib: weights, kvMib: kv },
        preset: { 'ctx-size': '32768' }, reasons: [{ knob: 'ctx-size', value: '32768', why: 'the model card allows it and it fits' }, { knob: 'split-mode', value: cards === 2 ? 'layer' : 'none', why: cards === 2 ? 'the layers are shared across both cards' : 'one card, so the other stays free' }] });
    }
    if (p === '/api/model-manager/card') return json({ sampling: { temperature: 0.7, top_p: 0.95 }, kind: 'chat', chatTemplate: true, contextLength: 32768 });
  }
  if (p === '/api/model-manager/overview' && req.method === 'GET') return json({ modelsDir: { path: '/models', disk: { free: 412e9 } } });
  if (CATALOG && (p === '/api/model-manager/search' || p.startsWith('/api/model-manager/downloads') || p.startsWith('/api/models/autotune/queue')) && USER.role !== 'admin') return json({ error: 'Administrator access is required.' }, 403);
  if (CATALOG && p === '/api/model-manager/search' && req.method === 'GET') {
    const delayMs = Number(process.env.QA_SEARCH_DELAY_MS || 0);
    if (delayMs > 0 && url.searchParams.get('q') === 'slow') await new Promise((r) => setTimeout(r, delayMs));
    const q = (url.searchParams.get('q') || '').toLowerCase();
    const trustedOnlyRaw = (url.searchParams.get('trustedOnly') ?? 'true').toLowerCase();
    const trustedOnly = !['false', '0', 'no', 'off', 'f', 'n'].includes(trustedOnlyRaw);
    const matched = Object.entries(CATALOG_REPOS).filter(([id]) => id.toLowerCase().includes(q) || (q === 'synthetic' && id.startsWith('synthetic/')));
    const all = matched.map(([id, groups]) => {
      const owner = id.split('/')[0] || '';
      const trusted = CATALOG_TRUSTED.has(owner.toLowerCase());
      const options = groups.filter((g) => g.bytes > 0).map((g) => ({
        path: g.files[0].path,
        bytes: g.bytes,
        shards: 1,
        gb: Number((g.bytes / 1e9).toFixed(2)),
        quant: g.quant,
        // Match real search.rs: fixed 6 GB -> 3.9 GB budget so UI tests prove smallest.fits is ignored.
        fits: g.bytes <= 3.9e9,
        reasons: g.bytes <= 3.9e9 ? [] : [`${(g.bytes / 1e9).toFixed(1)} GB does not fit the 3.9 GB the GPU can hold`],
      }));
      return {
        id, owner, downloads: 1200, likes: 3, trusted,
        options,
        best: options.find((o) => o.fits) || null,
        suitable: options.some((o) => o.fits),
        downloaded: (state.catalogHave || []).filter((f) => groups.some((g) => g.files[0].path === f)),
      };
    });
    const hiddenUntrusted = trustedOnly ? all.filter((r) => !r.trusted).length : 0;
    const results = trustedOnly ? all.filter((r) => r.trusted) : all;
    return json({
      budgetGb: 3.9,
      hubUrl: `https://huggingface.co/models?filter=gguf&search=${encodeURIComponent(q)}&sort=trending`,
      counts: { found: all.length, shown: results.length, hiddenUntrusted, hiddenUnsuitable: 0 },
      trusted: [...CATALOG_TRUSTED],
      results,
    });
  }
  if (p === '/api/model-manager/sections' && req.method === 'GET') {
    if (USER.role !== 'admin') return json({ error: 'Administrator access is required.' }, 403);
    const haveNames = new Set(state.models.map((x) => x.name));
    const unregistered = (state.catalogHave || [])
      .map((f) => String(f).split('/').pop().replace(/\.gguf$/i, '').replace(/-\d{5}-of-\d{5}$/, ''))
      .filter((name) => name && !haveNames.has(name));
    return json({ revision: 'r0', unregistered });
  }
  if ((m = /^\/api\/model-manager\/sections\/([^/]+)\/safe-defaults$/.exec(p)) && req.method === 'POST') {
    if (USER.role !== 'admin') return json({ error: 'Administrator access is required.' }, 403);
    const name = decodeURIComponent(m[1]);
    if (state.models.some((x) => x.name === name)) return json({ error: 'Section already exists.' }, 409);
    state.models.push({ name, sizeGB: 0.45, loaded: false, servable: true, chatCapable: true, kind: 'chat', labels: [], maxContext: 8192, suggested: false });
    return json({ ok: true, section: name });
  }
  if (CATALOG) catalogAdvance();
  if (CATALOG && (m = /^\/api\/model-manager\/downloads\/([^/]+)\/cancel$/.exec(p)) && req.method === 'POST') {
    const j = state.dlJobs.find((x) => x.id === m[1]);
    if (!j || !['queued', 'downloading'].includes(j.status)) return json({ error: 'not running' }, 409);
    j.status = 'canceled'; return json({ ok: true });
  }
  if (CATALOG && p === '/api/models/autotune/queue' && req.method === 'GET') return json({ items: state.tuneQueue || [] });
  if (CATALOG && (m = /^\/api\/models\/autotune\/queue\/([^/]+)\/start$/.exec(p)) && req.method === 'POST') {
    const item = (state.tuneQueue || []).find((x) => x.id === m[1]);
    if (!item || item.state !== 'waiting') return json({ error: 'not waiting' }, 409);
    item.state = 'running'; state.tuneStarts = (state.tuneStarts || 0) + 1; return json({ ok: true });
  }
  if (CATALOG && p === '/api/qa-catalog') {
    if (req.method === 'POST' && b.unknownJob) state.dlJobs.push({ id: `qa-dl-${state.dlJobs.length + 1}`, repo: 'synthetic/Direct', filename: 'Direct-Q4.gguf', status: 'downloading', pct: 0, speedH: '', etaH: '', bytes: null, downloaded: 3.1e9 });
    return json({ tuneStarts: state.tuneStarts || 0, jobs: state.dlJobs.length });
  }
  if (CATALOG && p === '/api/model-manager/downloads' && req.method === 'POST') {
    const group = Object.values(CATALOG_REPOS).flat().find((g) => g.files[0].path === b.path);
    state.dlJobs.push({ id: `qa-dl-${state.dlJobs.length + 1}`, repo: b.repo, filename: b.path, status: 'downloading', pct: 0, speedH: '', etaH: '', bytes: group ? group.bytes : null, downloaded: 0, startedAt: Date.now() });
    return json({ queued: [b.path] });
  }
  if (p === '/api/model-manager/downloads' && req.method === 'POST') { const f = b.path || b.filename || `${b.shardBase}-00001-of-00002.gguf`; state.dlJobs.push({ id: `qa-dl-${state.dlJobs.length + 1}`, repo: b.repo || b.url, filename: f, status: 'downloading', pct: 12, speedH: '48 MB/s', etaH: '2 min' }); return json({ queued: [f] }); }
  if (p === '/api/model-manager/downloads' && req.method === 'GET') return json({ jobs: state.dlJobs });
  const machinesOff = (state.machinesOff ??= new Set());
  if (p === '/api/models/machines' && req.method === 'POST' && b.action === 'enable') {
    if (USER.role !== 'admin') return json({ error: 'Administrator access is required.' }, 403);
    if (['local', 'web', 'engine'].includes(b.id)) return json({ error: 'That machine cannot be switched.', code: 'notSwitchable' }, 400);
    if (typeof b.enabled !== 'boolean') return json({ error: 'enabled must be true or false.', code: 'invalidEnabled' }, 400);
    if (b.enabled) machinesOff.delete(b.id); else machinesOff.add(b.id);
  }
  if (p === '/api/models/machines' && req.method === 'POST' && (b.action === 'tune' || b.action === 'tuneAbort')) {
    if (USER.role !== 'admin') return json({ error: 'Administrator required' }, 403);
    if (b.action === 'tune') {
      const TUNABLE_SERVICES = new Set(['chatFast', 'chatSmart', 'chatCode', 'chatCreative', 'vision']);
      const svc = typeof b.service === 'string' ? b.service : '';
      if (!TUNABLE_SERVICES.has(svc)) return json({ error: 'Invalid service', code: 'invalidService' }, 400);
      if (b.confirm !== true) return json({ error: 'Confirm required', code: 'confirmRequired' }, 400);
      // Match real Rust machine_service.rs: verify service is assigned to a remote enabled machine.
      const a83b = A83_B;
      let assigned = null;
      if (AI_PANE && process.env.QA_ROLES === '1') {
        if (svc === 'chatFast') assigned = { machine: { id: 'modelhost', name: 'MODELHOST' }, model: 'Synthetic-Flash' };
        else if (svc === 'chatSmart') assigned = { machine: { id: 'modelhost', name: 'MODELHOST' }, model: 'Synthetic-27B' };
        else if (svc === 'vision') assigned = { machine: { id: 'modelhost', name: 'MODELHOST' }, model: 'Synthetic-Vision' };
      } else if (a83b && svc === 'chatSmart') {
        assigned = { machine: { id: 'qa-m1', name: 'Garage box' }, model: 'Synthetic-Remote-70B' };
      }
      if (!assigned) return json({ error: 'This role does not run on a remote machine.', code: 'notOnMachine' }, 404);
      if (machinesOff.has(assigned.machine.id)) return json({ error: 'This machine is disabled.', code: 'machineDisabled' }, 409);
      if (state.machineTune && state.machineTune.state === 'running') return json({ error: 'Already running', code: 'tuneRunning' }, 409);
      state.machineTune = {
        id: 'qa-mt-1',
        service: svc,
        machine: assigned.machine,
        model: assigned.model,
        state: 'running',
        step: 'decode:list',
        stepIndex: 2,
        steps: 7,
        startedAt: new Date().toISOString(),
      };
      return json({ tune: state.machineTune }, 202);
    }
    if (state.machineTune && state.machineTune.state === 'running') {
      state.machineTune = { ...state.machineTune, state: 'aborted', code: 'aborted', finishedAt: new Date().toISOString() };
    }
    return json({ tune: state.machineTune || null }, 200);
  }
  if (p === '/api/models/machines' && req.method === 'GET' && url.searchParams.has('models')) {
    if (USER.role !== 'admin') return json({ error: 'Administrator required' }, 403);
    const machineId = url.searchParams.get('models') || '';
    const port = Number(url.searchParams.get('port') || '');
    if (!Number.isInteger(port) || port < 1 || port > 65535) return json({ error: 'Invalid port', code: 'invalidPort' }, 400);
    if (machineId !== 'qa-m1' && machineId !== 'modelhost') return json({ error: 'Unknown machine', code: 'unknownMachine' }, 404);
    return json({ models: ['Synthetic-Remote-70B', 'Synthetic-Remote-8B'] });
  }
  if (p === '/api/models/machines' && req.method === 'GET' && url.searchParams.get('tune') === '1') {
    if (USER.role !== 'admin') return json({ error: 'Administrator required' }, 403);
    return json({ tune: state.machineTune || null });
  }
  const jsonMachines = (v) => json({ ...v, machines: v.machines.map((m) => (machinesOff.has(m.id) ? { ...m, enabled: false } : m)) });
  if (p === '/api/models/machines' && (req.method === 'GET' || (req.method === 'POST' && b.action === 'enable'))) {
    if (USER.role !== 'admin') return json({ error: 'Administrator access is required.' }, 403);
    if (process.env.QA_ENGINE_MACHINES_FAIL === '1') return json({ error: 'boom' }, 500);
    if (AI_PANE) return jsonMachines({ machines: [{ id: 'web', builtIn: true, kind: 'server', name: 'Apphost', address: '127.0.0.1', services: ['reranker'] }, { id: 'modelhost', engineHost: true, roles: ['engine'], name: 'MODELHOST', address: 'http://10.250.0.133:18000', services: ['chatFast', 'chatSmart', 'embedding'] }],
      // QA_ROLES=1 (L47): jobs with models on them, so the Models page's "Who answers what" table has rows.
      services: process.env.QA_ROLES === '1' ? [{ id: 'chatFast', mode: 'chat', machine: 'modelhost', model: 'Synthetic-Flash' }, { id: 'chatSmart', mode: 'chat', machine: 'modelhost', model: 'Synthetic-27B' }, { id: 'vision', mode: 'chat', machine: 'modelhost' }, { id: 'embedding', mode: 'reindex', machine: 'modelhost', model: 'Synthetic-Embed' }, { id: 'reranker', mode: 'runtime', machine: 'web' }] : [], health: { services: {}, machines: { web: 'up', modelhost: 'up' } } });
    const a83b = A83_B;
    return jsonMachines({ machines: [{ id: 'local', builtIn: true, name: null, address: null, services: [] }, { id: 'qa-m1', name: 'Garage box', address: '10.0.0.42', services: a83b ? ['chatSmart', 'embedding'] : ['embedding'] }],
      services: [
        { id: 'chatFast', mode: 'chat', machine: 'local' },
        a83b ? { id: 'chatSmart', mode: 'chat', machine: 'qa-m1', port: 18080, model: 'Synthetic-Remote-70B' } : { id: 'chatSmart', mode: 'chat', machine: 'local' },
        { id: 'vision', mode: 'chat', machine: 'local' },
        { id: 'embedding', mode: 'reindex', machine: 'qa-m1', model: 'Synthetic-Embed' },
        { id: 'reranker', mode: 'runtime', machine: 'local' },
      ],
      health: {
        services: {},
        machines: { local: 'up', 'qa-m1': 'up' },
        ...(a83b ? {
          measured: {
            chatSmart: {
              contextTokens: 32768,
              thinking: false,
              vision: false,
              tune: {
                machineId: 'qa-m1',
                model: 'Synthetic-Remote-70B',
                measuredAt: '2026-12-27T00:00:00Z',
                contextTokens: 32768,
                decode: { tokensPerSecond: 34.5, workloads: [{ id: 'list', tokensPerSecond: 34.5, source: 'server' }] },
                prefill: [{ tokens: 4096, tokensPerSecond: 410.0, source: 'server' }],
                speculative: { measured: false, drafted: 0, accepted: 0, acceptance: null },
                recommendations: [],
              },
            },
          },
        } : {}),
      } });
  }
  // Engine page, Auto-tune and Usage tabs (synthetic). Shapes follow parseAutotune (src/v2/data/autotune-parse.ts) and parseUsage (src/shared/settings-data.ts).
  if (p === '/api/models/calibration') {
    if (USER.role !== 'admin') return json({ error: 'administrator required' }, 403);
    if (req.method === 'GET') {
      const model = url.searchParams.get('model') || '';
      const hist = [{ at: Date.now() - 86400000, status: 'passed', promptBudgetSeconds: 120, result: { maxCtx: 65536 } }];
      return json({ job: state.calJob || null, ...(model ? { history: hist } : {}) });
    }
    if (req.method === 'POST') {
      if (b.confirmPause !== true) return json({ error: 'Confirm that chat can pause and that Diary background jobs and other clients are stopped.' }, 400);
      const bud = b.promptBudgetSeconds === undefined ? 120 : Number(b.promptBudgetSeconds);
      if (!Number.isInteger(bud) || bud < 15 || bud > 1800) return json({ error: 'Choose a prompt time limit between 15 and 1800 seconds.' }, 400);
      if (state.calJob && state.calJob.status === 'running') return json({ error: 'A calibration is already running.' }, 409);
      state.calJob = { id: 'qa-cal-1', model: String(b.model || ''), promptBudgetSeconds: bud, status: 'running', phase: 'probe', startedAt: Date.now() };
      return json(state.calJob, 202);
    }
    return json({ error: 'Method not allowed' }, 405);
  }
  if (p === '/api/models/calibration/cancel' && req.method === 'POST') {
    if (USER.role !== 'admin') return json({ error: 'administrator required' }, 403);
    if (!state.calJob || state.calJob.status !== 'running') return json({ error: 'No calibration is running.' }, 409);
    state.calJob = { ...state.calJob, status: 'cancelled', finishedAt: Date.now() };
    return json(state.calJob, 202);
  }
  const evidencePayload = (model) => ({
    model,
    tracked: true,
    identityHash: 'a'.repeat(64),
    categories: A83_B
      ? [
        { category: 'context_capacity', state: 'verified', value: { ctx: 65536 }, result: 'passed', at: Date.now() - 86400000, suite: 'native', limitations: [] },
        { category: 'throughput', state: 'unverified', value: null, result: null, at: null, suite: null, limitations: [] },
        { category: 'vision', state: state.visionRechecked ? 'verified' : 'unverified', value: null, result: state.visionRechecked ? 'passed' : null, at: state.visionRechecked ? Date.now() : null, suite: state.visionRechecked ? 'vision-probe' : null, limitations: state.visionRechecked ? ['1x1 image accepted; not an accuracy test'] : [] },
      ]
      : [
        { category: 'context_limit', state: 'measured', value: 65536, result: null, at: Date.now() - 86400000, suite: 'native', limitations: [] },
        { category: 'throughput', state: 'unmeasured', value: null, result: null, at: null, suite: null, limitations: [] },
      ],
    external: state.evidenceImported
      ? {
        category: 'external_model_card',
        state: 'reported',
        value: {
          license: 'Apache-2.0',
          cardExcerpt: 'Synthetic chat model card with open weights.',
          evaluationClaims: [{ task: 'Reasoning', dataset: 'Synthetic-Eval', metric: 'accuracy', value: '84.2%' }],
        },
        at: Date.now(),
        provenance: { sourceUrl: 'https://huggingface.co/synthetic/model' },
        limitations: [],
      }
      : { category: 'external_model_card', state: 'unverified', value: null, at: null, provenance: null, limitations: [] },
  });
  if (p === '/api/models/evidence' && req.method === 'GET') {
    const model = url.searchParams.get('model') || 'Synthetic-Chat';
    return json(evidencePayload(model));
  }
  if (p === '/api/models/evidence/import' && req.method === 'POST') {
    if (USER.role !== 'admin') return json({ error: 'administrator required' }, 403);
    const model = String(b.model || 'Synthetic-Chat');
    state.evidenceImported = true;
    return json(evidencePayload(model));
  }
  if (p === '/api/models/evidence/recheck' && req.method === 'POST') {
    if (USER.role !== 'admin') return json({ error: 'administrator required' }, 403);
    if (b.category !== 'vision') return json({ error: 'Only vision can be rechecked here.' }, 400);
    const model = String(b.model || 'Synthetic-Chat');
    state.visionRechecked = true;
    return json(evidencePayload(model));
  }
  if (p === '/api/models/estimate' && req.method === 'GET') {
    if (USER.role !== 'admin') return json({ error: 'Administrator required' }, 403);
    const model = url.searchParams.get('model') || '';
    if (!model) return json({ error: 'Choose a model' }, 400);
    return json({
      model,
      budgetGib: 24,
      chat: true,
      sizeable: true,
      arch: 'qwen2',
      nativeCtx: 32768,
      modelGib: 14.5,
      pinnedGib: 0.4,
      reserveGib: 1.0,
      safety: 1.05,
      moe: false,
      rows: [
        { ctx: 8192, kvQ8Gib: 2.0 },
        { ctx: 16384, kvQ8Gib: 4.0 },
        { ctx: 32768, kvQ8Gib: 8.5 },
      ],
      current: { ctx: 8192, kv: 'q8_0' },
      cacheRamGib: 0,
    });
  }
  const autotuneSnapshots = (state.autotuneSnapshots ??= (A83_B ? {
    'Synthetic-27B': { model: 'Synthetic-27B', savedAt: Date.now() - 2 * 3600000, iniRevision: 'qa-rev-1' },
    'Synthetic-27B-long': { model: 'Synthetic-27B-long', savedAt: Date.now() - 3 * 3600000, iniRevision: 'qa-rev-long-1' },
  } : {}));
  const autotuneHistoryCleared = (state.autotuneHistoryCleared ??= new Set());
  const autotuneStatusPayload = (model) => {
    const allow = state.allowQ5Kv === true;
    const oldServer = process.env.QA_TUNE_OLD_SERVER === '1';
    const snapErr = process.env.QA_TUNE_SNAPSHOT_ERROR === '1';
    const snap = model ? autotuneSnapshots[model] : null;
    const snapFields = oldServer || !model ? {} : snapErr
      ? { hasPreTuneSnapshot: false, preTuneSnapshotError: true }
      : snap
        ? { hasPreTuneSnapshot: true, preTuneSnapshotSavedAt: snap.savedAt }
        : { hasPreTuneSnapshot: false };
    const hist = model && autotuneHistoryCleared.has(model)
      ? []
      : [{ at: Date.now() - 2 * 86400000, specLabel: `Synthetic ${model || 'model'} · 8k context`, generation: 41.7 }, { at: Date.now() - 9 * 86400000, specLabel: 'Synthetic model · 4k context', generation: 38.2 }];
    return {
      job: state.autotuneJob || null,
      history: hist,
      kvCandidates: allow ? ['bf16', 'q8_0', 'q5_1', 'q5_0'] : ['bf16', 'q8_0'],
      settings: { allowQ5Kv: allow },
      modes: { fast: { defaultSeconds: 120, maxSeconds: 1800 }, long: { defaultSeconds: 1800, maxSeconds: 1800 } },
      ...(model ? { longId: `${model}-long`, longHistory: [] } : {}),
      ...snapFields,
    };
  };
  if (p === '/api/models/autotune/snapshots' && req.method === 'GET') {
    if (USER.role !== 'admin') return json({ error: 'administrator required' }, 403);
    if (process.env.QA_TUNE_OLD_SERVER === '1') return json({ error: 'Auto-tune is unavailable' }, 404);
    return json({ snapshots: Object.values(autotuneSnapshots) });
  }
  if (p === '/api/models/autotune/restore' && req.method === 'POST') {
    if (USER.role !== 'admin') return json({ error: 'administrator required' }, 403);
    if (process.env.QA_TUNE_OLD_SERVER === '1') return json({ error: 'Auto-tune is unavailable' }, 404);
    const model = typeof b.model === 'string' ? b.model : '';
    if (!model.trim() || model.includes('..') || model.includes('/') || model.includes('\\')) {
      return json({ error: 'Invalid model name.' }, 400);
    }
    const j = state.autotuneJob;
    const busyOnModel = !!j && j.status === 'running' && (
      j.model === model || (Array.isArray(j.models) && j.models.some((m) => m.model === model || m.base === model))
    );
    if (busyOnModel) {
      return json({ error: 'Auto-tune is currently running for this model. Cancel it before restoring settings.' }, 409);
    }
    if (process.env.QA_TUNE_SNAPSHOT_ERROR === '1') {
      return json({ error: 'Saved pre-tune settings could not be read.' }, 500);
    }
    if (process.env.QA_TUNE_RESTORE_FAIL === '500') return json({ error: 'Internal error' }, 500);
    if (process.env.QA_TUNE_RESTORE_FAIL === '503') return json({ error: 'The model server is not responding.' }, 503);
    const snap = autotuneSnapshots[model];
    if (!snap) return json({ error: 'No saved pre-tune settings found for this model.' }, 404);
    delete autotuneSnapshots[model];
    autotuneHistoryCleared.add(model);
    if (process.env.QA_TUNE_POST_RESTORE_FAIL === '1') state.autotuneFailNextGet = true;
    return json({ restored: true, model, revision: 'qa-restored', savedAt: snap.savedAt });
  }
  if (p === '/api/models/autotune/untuned' && req.method === 'GET') {
    if (USER.role !== 'admin') return json({ error: 'Administrator required' }, 403);
    // QA_TUNE_UNGUARDED: a server that does not say yet that it leaves hand-made settings alone
    // QA_TUNE_UNTUNED_DRIFT=1: list changes after the first read so list-drift guards can be exercised.
    state.untunedReads = (state.untunedReads || 0) + 1;
    const untunedModels = process.env.QA_TUNE_UNTUNED_DRIFT === '1' && state.untunedReads > 1
      ? ['Synthetic-Drifted']
      : ['Synthetic-Flash'];
    const skipped = [
      { model: 'Synthetic-Embed', reason: 'Not a configured chat model' },
      ...(A83_B ? [
        { model: 'Synthetic-Hand-Tuned', reason: 'Set up by hand' },
        { model: 'Synthetic-Drafter', reason: 'Draft helper model' },
      ] : []),
    ];
    return json({ models: untunedModels, skipped, ...(process.env.QA_TUNE_UNGUARDED ? {} : { skipsHandTuned: true }) });
  }
  if (p === '/api/models/autotune/settings' && req.method === 'POST') {
    if (USER.role !== 'admin') return json({ error: 'Administrator required' }, 403);
    if (typeof b.allowQ5Kv !== 'boolean' || typeof b.model !== 'string' || !b.model.trim()) return json({ error: 'Invalid settings' }, 400);
    // Match real Rust autotune_settings.rs: refuse changes while model sits unfinished in an active/resumable tune.
    const j = state.autotuneJob;
    if (j && ['running', 'cancelled', 'interrupted', 'failed'].includes(j.status)) {
      const locked = Array.isArray(j.models) && j.models.length > 0
        ? j.models.some((m) => (m.model === b.model || m.base === b.model) && m.status !== 'passed')
        : j.model === b.model;
      if (locked) return json({ error: 'Wait until the current tune finishes or is dismissed.' }, 409);
    }
    state.allowQ5Kv = b.allowQ5Kv;
    return json(autotuneStatusPayload(String(b.model)));
  }
  if (p === '/api/models/autotune/cancel' && req.method === 'POST') {
    if (USER.role !== 'admin') return json({ error: 'administrator required' }, 403);
    if (!state.autotuneJob || state.autotuneJob.status !== 'running') return json({ error: 'No auto-tune is running.' }, 409);
    // Match real Rust autotune_cancel_routes.rs: 202 with status:'running' first while restoring settings; transitions to 'cancelled' on subsequent GET poll.
    state.autotuneCancelling = true;
    return json(state.autotuneJob, 202);
  }
  if (p === '/api/models/autotune/resume' && req.method === 'POST') {
    if (USER.role !== 'admin') return json({ error: 'administrator required' }, 403);
    if (b.confirmPause !== true) return json({ error: 'Confirm pause required' }, 400);
    if (!state.autotuneJob || !['cancelled', 'interrupted', 'failed'].includes(state.autotuneJob.status)) return json({ error: 'No resumable auto-tune' }, 409);
    state.autotuneCancelling = false;
    state.autotuneJob = { ...state.autotuneJob, status: 'running', phase: 'context' };
    return json(state.autotuneJob, 202);
  }
  if (p === '/api/models/autotune/clear' && req.method === 'POST') {
    if (USER.role !== 'admin') return json({ error: 'administrator required' }, 403);
    if (!state.autotuneJob || state.autotuneJob.status === 'running') return json({ error: 'Cannot clear' }, 409);
    state.autotuneCancelling = false;
    state.autotuneJob = null;
    return json({ cleared: true });
  }
  if (p === '/api/models/autotune' && req.method === 'POST') {
    if (USER.role !== 'admin') return json({ error: 'administrator required' }, 403);
    // Match real Rust autotune-start/src/lib.rs admission checks.
    if (b.confirmPause !== true) return json({ error: 'Confirm pause required' }, 400);
    if (b.mode !== undefined && b.mode !== 'fast' && b.mode !== 'long') return json({ error: 'Invalid mode' }, 400);
    const mode = b.mode === undefined ? 'fast' : b.mode;
    if (mode === 'long' && b.untuned === true) return json({ error: 'Long mode cannot be used with untuned bulk run.' }, 400);
    if (b.promptBudgetSeconds !== undefined && b.promptBudgetSeconds !== null) {
      if (typeof b.promptBudgetSeconds !== 'number' || !Number.isInteger(b.promptBudgetSeconds) || b.promptBudgetSeconds < 15 || b.promptBudgetSeconds > 1800) {
        return json({ error: 'Choose a prompt time limit between 15 and 1800 seconds.' }, 400);
      }
    }
    if (state.autotuneJob && state.autotuneJob.status === 'running') return json({ error: 'Already running' }, 409);
    if (!b.untuned) {
      if (typeof b.model !== 'string' || !b.model.trim()) return json({ error: 'Choose a model' }, 400);
      if (state.models.some((m) => m.name === b.model && m.system)) return json({ error: 'System routing model cannot be tuned.' }, 400);
    }
    const targetModel = b.untuned ? 'Synthetic-Flash' : String(b.model);
    const snapTarget = mode === 'long' ? `${targetModel}-long` : targetModel;
    if (!autotuneSnapshots[snapTarget]) {
      autotuneSnapshots[snapTarget] = { model: snapTarget, savedAt: Date.now(), iniRevision: 'qa-rev-before-tune' };
    }
    autotuneHistoryCleared.delete(snapTarget);
    state.autotuneCancelling = false;
    state.autotuneJob = {
      id: 'qa-at-1',
      model: targetModel,
      bulk: Boolean(b.untuned),
      mode,
      status: 'running',
      phase: 'kv',
      startedAt: Date.now(),
      models: [{ model: targetModel, status: 'running', phases: [{ id: 'kv', label: 'KV cache', status: 'running', steps: [{ id: 'kv-q8', label: 'KV cache q8_0', status: 'running' }] }] }],
    };
    return json(state.autotuneJob, 202);
  }
  if (p === '/api/models/autotune' && req.method === 'GET') {
    if (USER.role !== 'admin') return json({ error: 'administrator required' }, 403);
    if (state.autotuneFailNextGet) {
      state.autotuneFailNextGet = false;
      return json({ error: 'Auto-tune state is unavailable. Try again shortly.' }, 503);
    }
    if (state.autotuneJob && state.autotuneJob.status === 'running' && state.autotuneCancelling) {
      state.autotuneJob = { ...state.autotuneJob, status: 'cancelled', finishedAt: Date.now() };
      state.autotuneCancelling = false;
    }
    const model = url.searchParams.get('model') || '';
    return json(autotuneStatusPayload(model));
  }
  if ((p === '/api/usage' || p === '/api/usage/aggregate') && req.method === 'GET') {
    const agg = p === '/api/usage/aggregate';
    if (agg && USER.role !== 'admin') return json({ error: 'administrator required' }, 403);
    const mult = agg ? 3 : 1;
    const day = (n) => new Date(Date.now() - n * 86400000).toISOString().slice(0, 10);
    const days = Array.from({ length: 14 }, (_, i) => ({ day: day(13 - i), input: (1200 + i * 90) * mult, output: (800 + i * 60) * mult, replies: (3 + (i % 5)) * mult }));
    const sum = (rows) => rows.reduce((a, r) => ({ input: a.input + r.input, output: a.output + r.output, replies: a.replies + r.replies }), { input: 0, output: 0, replies: 0 });
    const tot = sum(days);
    const hours = Array.from({ length: 24 }, (_, h) => (h === 14 ? 12 * mult : h >= 9 && h <= 18 ? 3 * mult : 0));
    const cost = (t) => ({ amount: null, pricedSubtotal: 0, pricedTokens: 0, unattributedTokens: t, unpricedModels: ['Synthetic-Chat'] });
    return json({ allTime: tot, last7: sum(days.slice(-7)), last30: tot, days,
      models: [{ name: 'Synthetic-Chat', input: Math.round(tot.input * 0.7), output: Math.round(tot.output * 0.7), replies: Math.round(tot.replies * 0.7) }, { name: 'Synthetic-Fast', input: Math.round(tot.input * 0.3), output: Math.round(tot.output * 0.3), replies: Math.round(tot.replies * 0.3) }],
      tools: [{ name: 'web_search', calls: 11 * mult }, { name: 'read_file', calls: 7 * mult }],
      hours, peakHour: { hour: 14, replies: 12 * mult },
      timeZone: 'UTC', activeDays: days.length, currentStreak: 4, longestStreak: days.length, retentionDays: 365,
      costs: { currency: 'USD', configured: false, allTime: cost(1000 * mult), last7: cost(500 * mult), last30: cost(1000 * mult) },
      ...(agg ? { aggregate: { accounts: 3, unreadableAccounts: 0, checkedAt: Date.now() } } : {}) });
  }
  // QA_AGENT=1 serves GET /api/agent/status (administrators): the always-online agent's counts-only status, schemaVersion 1, synthetic. Unset: there is no status to give.
  if (p === '/api/agent/status' && req.method === 'GET') {
    if (!process.env.QA_AGENT) return json({ schemaVersion: 1, available: false });
    const now = Date.now();
    return json({ schemaVersion: 1, service: 'qa-agent', localOnly: true, state: 'idle', updatedAtUtc: new Date(now).toISOString(), lastTickUtc: new Date(now - 20000).toISOString(), lastTickOutcome: 'user_recent_activity', tickCount: 8,
      queue: { source: 'gate_status', waiting: 0, userWaiting: 0, running: 0, swapping: false, etaS: 0 },
      counts: { activeItems: 2, shortTermMemories: 0, longTermMemories: 5, verifiedMethods: 5, toolsBuilt: 7, diaryLaneEnabled: false, diaryProfileEntries: 0 },
      recentActions: [{ tsUtcMs: now - 120000, kind: 'wake_skipped', reasonCode: 'user_recent_activity', ok: true }, { tsUtcMs: now - 60000, kind: 'rest_consolidated', reasonCode: 'short_to_long_promoted', ok: true }, { tsUtcMs: now - 30000, kind: 'error', reasonCode: 'llm_call_failed', ok: false }] });
  }
  // QA_QUEUE: how many turns wait for the model right now (see streamReply). Unset: the route does not exist (404).
  if (p === '/api/inference/queue' && req.method === 'GET' && process.env.QA_QUEUE) return json({ waiting: Date.now() < queueDemo.until ? 2 : 0, running: 1, swapping: false, etaS: null, updatedAt: Date.now() });
  // QA_LIBRARY=on|stale|archive-down|empty|fail serves GET /api/model-library (administrators; a member gets 403): the model library tree, synthetic names only. Unset: the route does not
  // exist (404), as on a server that has not got it yet. archive-down: the archive root is unreachable (ok false, its models absent); fail: 500; empty: nothing in the library.
  if (p === '/api/model-library' && req.method === 'GET' && process.env.QA_LIBRARY) {
    if (USER.role !== 'admin') return json({ error: 'forbidden' }, 403);
    const mode = process.env.QA_LIBRARY;
    if (mode === 'fail') return json({ error: 'boom' }, 500);
    const GB = 1073741824;
    const m = (name, folder, state, extra = {}) => ({ name, path: `${folder ? folder + '/' : ''}${name}`, folder, sizeBytes: Math.round((extra.gb ?? 4.2) * GB), quant: extra.quant === undefined ? 'Q4_K_M' : extra.quant,
      location: extra.location || 'local', state, held: !!extra.held, onArchive: !!extra.onArchive, iniSection: state === 'loaded' ? name : null, files: 1, modifiedAt: Date.now() - 86400000 });
    const arc = (name, folder, extra = {}) => m(name, folder, 'archived', { ...extra, location: 'archive' });
    const sp = (specialtyId, specialty, models) => ({ specialtyId, specialty, models });
    const down = mode === 'archive-down';
    const types = mode === 'empty' ? [] : [
      { typeId: 'language-models', type: 'Language models', specialties: [
        sp('general', 'General', [m('synth-chat-large', 'models', 'loaded', { gb: 17.1 }), m('synth-chat-small', 'models', 'ready', { gb: 2.3, quant: 'Q8_0' }), ...(down ? [] : [arc('synth-chat-retired', 'llm', { gb: 9.8 })])]),
        sp('code', 'Code', [m('synth-coder-mid', 'models', 'ready', { gb: 8.4 })]),
      ] },
      { typeId: 'embeddings', type: 'embeddings', specialties: [sp('general', 'General', [m('synth-embed-a', 'models', 'loaded', { gb: 0.6, quant: 'F16' }), m('synth-embed-held', 'library/held-models', 'ready', { gb: 1.1, held: true })])] },
      { typeId: 'reranking', type: 'reranking', specialties: [sp('general', 'General', [m('synth-rerank-a', 'models', 'ready', { gb: 0.7 })])] },
      { typeId: 'routing', type: 'routing', specialties: [sp('general', 'General', [m('synth-router-a', 'models', 'loaded', { gb: 1.2 })])] },
      { typeId: 'vision', type: 'Vision and omni', specialties: [sp('general', 'General', [m('synth-vision-a', 'models', 'ready', { gb: 5.5, onArchive: !down })])] },
      ...(down ? [] : [
        { typeId: 'audio', type: 'audio', specialties: [sp('transcription', 'transcription', [arc('synth-listen-a', 'specialists/audio/transcription', { gb: 1.5 })]), sp('tts', 'tts', [arc('synth-voice-a', 'specialists/audio/tts', { gb: 0.4 }), arc('synth-voice-b', 'specialists/audio/tts', { gb: 0.9 })])] },
        { typeId: 'image', type: 'image', specialties: [sp('generation', 'generation', [arc('synth-paint-a', 'specialists/image/generation', { gb: 6.9, quant: null })]), sp('upscaling', 'upscaling', [arc('synth-sharp-a', 'specialists/image/upscaling', { gb: 0.1, quant: null })])] },
        { typeId: 'other', type: 'Other', specialties: [sp('general', 'General', [arc('synth-misc-a', 'other-models', { gb: 3.3, quant: null })])] },
      ]),
    ];
    const count = (loc) => types.reduce((n, t) => n + t.specialties.reduce((k, x) => k + x.models.filter((y) => y.location === loc).length, 0), 0);
    return json({ generatedAt: Date.now(), stale: mode === 'stale', sources: [{ id: 'local', ok: true, error: null, models: count('local') }, { id: 'archive', ok: !down, error: down ? 'unreachable' : null, models: down ? null : count('archive') }], types });
  }
  // Engine > Live device readings (synthetic; GET /api/engine/devices, the Backend plan's #8). "This server" carries measured readings, its built-in graphics share the RAM,
  // a second graphics card reports only a temperature, and the machines that run the engine have no reader yet (source "none"). A member gets the reduced device fields.
  if (p === '/api/engine/devices' && req.method === 'GET' && ENGINE_VIEW) {
    if (process.env.QA_ENGINE_NODEVICES === '1') return json({ error: 'not_found' }, 404);
    if (process.env.QA_ENGINE_DEVICES_FAIL === '1') return json({ error: 'boom' }, 500);
    const wave = Math.sin(Date.now() / 9000);
    const GIB = 1073741824;
    const devices = [
      { id: 'igpu0', kind: 'igpu', name: 'Synthetic iGPU', memTotalBytes: 17719517184, memUsedBytes: Math.round((2.4 + 0.2 * wave) * GIB), shared: { usedBytes: 411041792, totalBytes: 15572033536 }, sharesMemoryWith: 'ram',
        utilPct: Math.round(14 + 8 * wave), tempC: Math.round((46 + 3 * wave) * 10) / 10, powerW: 37, powerScope: 'package', clockMhz: 600 + Math.round(40 * wave), link: null },
      { id: 'gpu0', kind: 'gpu', name: 'Synthetic GPU', memTotalBytes: null, memUsedBytes: null, shared: null, sharesMemoryWith: null, utilPct: null, tempC: 44, powerW: null, powerScope: null, clockMhz: null, link: null },
      { id: 'ram', kind: 'ram', name: 'RAM', memTotalBytes: 31143071744, memUsedBytes: Math.round((14.8 + 0.3 * wave) * GIB) },
      { id: 'cpu', kind: 'cpu', name: 'CPU', utilPct: Math.round((12.5 + 4 * wave) * 10) / 10 },
    ];
    const reduced = (d) => ({ id: d.id, kind: d.kind, name: d.name, memTotalBytes: d.memTotalBytes ?? null, memUsedBytes: d.memUsedBytes ?? null, sharesMemoryWith: d.sharesMemoryWith ?? null, ...('inference' in d ? { inference: d.inference } : {}) });
    // QA_AI_PANE=1 (S4): the engine machine MODELHOST has an exporter: two graphics cards, one that runs models (power and busy measured) and one that does not (its power
    // not measured yet), and its RAM. `inference` says which card runs models (the field S4 asks the Backend for).
    const modelhost = [
      { id: 'gpu0', kind: 'gpu', name: 'Synthetic GPU A', inference: true, memTotalBytes: Math.round(15.9 * GIB), memUsedBytes: Math.round((9.1 + 0.1 * wave) * GIB), utilPct: Math.round(63 + 5 * wave), powerW: 41, tempC: 58 },
      { id: 'gpu1', kind: 'gpu', name: 'Synthetic GPU B', inference: CATALOG, memTotalBytes: Math.round(15.9 * GIB), memUsedBytes: Math.round(0.4 * GIB), utilPct: 2, powerW: null, tempC: 40 },
      { id: 'ram', kind: 'ram', name: 'RAM', memTotalBytes: Math.round(61.5 * GIB), memUsedBytes: Math.round(22.3 * GIB) },
    ];
    const admin = USER.role === 'admin';
    // measuredAt moves on with every read, unless QA_ENGINE_DEVICES_STALE=1 freezes it a minute before the stub started (the figures themselves keep moving, so only the time says they are old).
    const measuredAt = process.env.QA_ENGINE_DEVICES_STALE === '1' ? new Date(STUB_STARTED - 60_000).toISOString() : new Date().toISOString();
    const doing = process.env.QA_ENGINE_ACTIVITY || 'busy';
    if (process.env.QA_ENGINE_BACKEND === '1') {
      const none = { name: null, memUsedBytes: null, memTotalBytes: null, inference: null };
      const real = [
        { ...none, id: 'gpu0', kind: 'gpu', utilPct: doing === 'busy' ? Math.round(81 + 6 * wave) : 0, tempC: 61, powerW: 92.4, clockMhz: 2400 },
        { ...none, id: 'cpu', kind: 'cpu', utilPct: Math.round(12 + 4 * wave), tempC: 48, powerW: null, clockMhz: null },
        { ...none, id: 'ram', kind: 'ram', utilPct: null, memUsedBytes: 23622320128, memTotalBytes: 102005473280, tempC: null, powerW: null, clockMhz: null },
      ];
      return json({ measuredAt, activity: [
        { model: 'Synthetic-27B', machineId: 'engine', state: doing, tokensPerSecond: null },
        { model: 'Synthetic-Embed', machineId: 'engine', state: 'idle', tokensPerSecond: Math.round((42 + 6 * wave) * 10) / 10 },
        { model: 'Synthetic-Rerank', machineId: 'engine', state: 'unknown', tokensPerSecond: null },
      ], machines: [{ machineId: 'engine', name: 'engine', kind: 'engine', source: 'agent', reason: 'unsupportedDriver', windowMs: 2000, devices: admin ? real : real.map(reduced) }] });
    }
    // QA_ENGINE_SLOTS=1: the slots of the big model, for an administrator; =new: a model that was just loaded; =part: the engine's log does not say everything.
    const slot = (id, working, contextUsed, drafts) => ({ id, working, contextUsed, contextSize: 262144, draftAccepted: drafts?.[0] ?? null, draftGenerated: drafts?.[1] ?? null, draftReplies: drafts?.[2] ?? 0 });
    const slotMode = admin && process.env.QA_ENGINE_SLOTS;
    const slots = !slotMode ? {} : { sharedContext: true, slots: slotMode === 'new' ? [slot(0, false, 0), slot(1, false, 0)]
      : slotMode === 'part' ? [slot(0, false, 9412, [96, 190, 1]), { id: 1, working: null, contextUsed: null, contextSize: 262144, draftAccepted: null, draftGenerated: null, draftReplies: null }]
      : [slot(0, doing === 'busy', 151240, [5751, 9637, 20]), slot(1, false, 9412, [96, 190, 7])] };
    const activity = [
      { model: 'Synthetic-27B', machineId: 'local', state: doing, tokensPerSecond: null, ...slots },
      { model: 'Synthetic-Embed', machineId: 'local', state: 'idle', tokensPerSecond: Math.round((42 + 6 * wave) * 10) / 10 },
    ];
    return json({ measuredAt, ...(doing === 'none' ? {} : { activity }), machines: [
      { machineId: 'server', name: 'This server', kind: 'server', source: 'local', reason: null, devices: admin ? devices : devices.map(reduced) },
      PLACEMENT_NAMED
        ? { machineId: 'local', name: 'Local engine', kind: 'engine', source: 'agent', reason: null, devices: [{ id: 'gpu0', kind: 'gpu', name: 'Synthetic GPU A', memTotalBytes: 17179869184, memUsedBytes: 12884901888 }, { id: 'gpu1', kind: 'gpu', name: 'Synthetic GPU B', memTotalBytes: 17179869184, memUsedBytes: 6442450944 }, { id: 'ram', kind: 'ram', name: 'RAM', memTotalBytes: 68719476736, memUsedBytes: 8589934592 }] }
        : { machineId: 'local', name: 'Local engine', kind: 'engine', source: 'none', reason: 'noExporter', devices: [] },
      { machineId: 'qa-m1', name: 'Garage box', kind: 'engine', source: 'none', reason: 'noExporter', devices: [] },
      ...(AI_PANE ? [{ machineId: 'modelhost', name: 'MODELHOST', kind: 'engine', source: 'agent', reason: null, devices: admin ? modelhost : modelhost.map(reduced) }] : []),
    ] });
  }
  // Engine > Live layer strip (synthetic; GET /api/engine/placement, the Backend plan's #9, administrators only: a member gets 403). One resident model spread over two devices
  // with a per-layer list (48 layers, 32 on the first device and 16 on the second) and one without a list (so its row has no strip). QA_ENGINE_PLACEMENT=estimated labels the
  // numbers an estimate (the layer map is then 'derived'); =wide spreads 160 layers over three devices (the strip groups them into runs); =off answers 404 (the route is not there);
  // =nolayers leaves every list out (nothing is drawn). With any of the first three set, the local engine machine also reports its devices, so the strip can name them from data.
  if (p === '/api/engine/placement' && req.method === 'GET' && ENGINE_VIEW) {
    if (PLACEMENT === 'off') return json({ error: 'not_found' }, 404);
    if (USER.role !== 'admin') return json({ error: 'Administrator access is required.' }, 403);
    const GIB = 1073741824;
    const estimated = PLACEMENT === 'estimated';
    const split = PLACEMENT === 'wide' ? [['gpu0', 90], ['gpu1', 50], ['ram', 20]] : [['gpu0', 32], ['gpu1', 16]];
    const layers = split.flatMap(([deviceId, n], k) => Array.from({ length: n }, (_, j) => ({ i: split.slice(0, k).reduce((a, [, m]) => a + m, 0) + j, deviceId, expertsDeviceId: null })));
    const withLayers = PLACEMENT !== 'nolayers';
    return json({ version: 'pl-qa-1', models: [
      { model: 'Synthetic-27B', machineId: 'local', roles: ['smart'], parts: split.map(([deviceId, n]) => ({ deviceId, weightsBytes: Math.round(n * 0.2 * GIB), kvBytes: Math.round(n * 0.04 * GIB), computeBytes: 300000000 })), spill: { ramBytes: 0, ssdBytes: 0 }, ctx: 32768, kvType: 'q8_0', splitMode: 'layer', source: estimated ? 'estimated' : 'measured', ...(withLayers ? { layers, layersSource: estimated ? 'derived' : 'measured' } : {}) },
      { model: 'Synthetic-Embed', machineId: 'local', roles: ['embedding'], parts: [{ deviceId: 'gpu0', weightsBytes: 600000000, kvBytes: 0, computeBytes: 12000000 }], spill: { ramBytes: 0, ssdBytes: 0 }, ctx: 8192, kvType: 'f16', splitMode: 'none', source: 'measured' },
    ] });
  }
  const ensureA83cState = () => {
    if (!state.a83cEmbed) {
      const stage = process.env.QA_A83C_EMBED_STAGE || 'idle';
      const managed = process.env.QA_A83C_EMBED_MANAGED !== '0';
      const baseUrl = process.env.QA_A83C_EMBED_URL || 'http://embed-shared.example:8080/v1';
      state.a83cEmbed = {
        managed,
        baseUrl,
        serviceEnabled: stage !== 'off',
        serviceStale: false,
        active: { profile: 'nomic-v1', model: stage === 'switched' ? 'Synthetic-Embed-V2' : 'Synthetic-Embed-V1', baseUrl },
        next: stage === 'reindexing' || stage === 'ready' ? { profile: 'embeddinggemma-2', model: 'Synthetic-Embed-V2', baseUrl } : null,
        previous: stage === 'switched' ? { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', baseUrl } : null,
        diary: {
          active: { profile: 'nomic-v1', model: 'Synthetic-Embed-V1', base_url: baseUrl },
          next: null,
          previous: null,
        },
        vectors: stage === 'ready' ? 1000 : 420,
        chunks: 1000,
        ready: stage === 'ready',
        running: null,
        stale: false,
        nextHeld: null,
        lastPass: null,
      };
    }
    if (!state.a83cReranker) {
      state.a83cReranker = {
        enabled: false,
        choice: null,
        source: 'deployment',
        options: [
          { id: 'tei', backend: 'tei', model: 'Synthetic-TEI-Reranker' },
          { id: 'llamacpp:Synthetic-BGE-Reranker', backend: 'llamacpp', model: 'Synthetic-BGE-Reranker' },
        ],
      };
    }
    if (!state.a83cDecision) {
      state.a83cDecision = { url: 'http://127.0.0.1:8040', timeoutMs: 1500, source: 'deployment', machineUrl: null };
    }
  };
  if (p === '/api/models/assignments' && req.method === 'GET' && process.env.QA_A83C === '1') {
    ensureA83cState();
    const emb = state.a83cEmbed;
    const isAdmin = USER.role === 'admin';
    return json({
      admin: isAdmin,
      available: true,
      services: [
        {
          id: 'embedding',
          model: emb.active.model,
          state: emb.next ? 'switching' : emb.serviceEnabled ? 'active' : 'off',
          ...(emb.next ? { next: emb.next.model, ready: emb.ready } : {}),
          canChange: isAdmin,
          managed: emb.managed,
          ...(isAdmin && emb.managed ? { canTurnOff: emb.serviceEnabled && !emb.next } : {}),
          ...(isAdmin ? {
            baseUrl: emb.baseUrl,
            options: [
              { model: 'Synthetic-Embed-V1', profile: 'nomic-v1', served: true },
              { model: 'Synthetic-Embed-V2', profile: 'embeddinggemma-2', served: true },
            ],
          } : {}),
        },
        {
          id: 'reranker',
          model: state.a83cReranker.enabled ? (state.a83cReranker.options.find((o) => o.id === state.a83cReranker.choice)?.model ?? null) : null,
          state: state.a83cReranker.enabled ? 'active' : 'off',
          canChange: isAdmin,
          ...(isAdmin ? { enabled: state.a83cReranker.enabled, choice: state.a83cReranker.choice, source: state.a83cReranker.source, choices: state.a83cReranker.options } : {}),
        },
        {
          id: 'decision',
          model: state.a83cDecision.model || 'Synthetic-Decision-Fast',
          state: 'active',
          canChange: false,
          ...(isAdmin ? { source: state.a83cDecision.machineUrl ? 'machine' : state.a83cDecision.source, models: ['Synthetic-Decision-Fast', 'Synthetic-Decision-Standard'], deploymentModel: 'Synthetic-Decision-Fast' } : {}),
        },
        { id: 'sensitivity', model: null, state: 'active', canChange: false, shared: true },
      ],
    });
  }
  if (p === '/api/models/assignments' && req.method === 'GET' && ENGINE_VIEW) return json({ admin: USER.role === 'admin', services: [{ id: 'embedding', model: 'Synthetic-Embed', state: 'active', canChange: false }, { id: 'reranker', model: null, state: 'off', canChange: false }, { id: 'decision', model: 'Synthetic-Router', state: 'active', canChange: false }, { id: 'sensitivity', model: null, state: 'active', canChange: false, shared: true }] });
  if (p === '/api/models/assignments' && req.method === 'GET') return process.env.QA_RELEASE === '1' ? json({ admin: true, services: [{ id: 'embedding', model: 'Synthetic-Other', state: 'ready', canChange: true, managed: true }, { id: 'reranker', model: null, state: 'off', canChange: true }] }) : json({ error: 'Not found.' }, 404);
  if (p === '/api/embedding') {
    if (USER.role !== 'admin') return json({ error: 'Administrator required' }, 403);
    ensureA83cState();
    const emb = state.a83cEmbed;
    const view = () => ({
      projects: {
        active: emb.active,
        next: emb.next,
        previous: emb.previous,
        source: 'saved',
        coverage: {
          active: { indexes: 2, chunks: emb.chunks, vectors: emb.chunks, unavailable: 0, complete: true, ready: true },
          next: emb.next ? { indexes: 2, chunks: emb.chunks, vectors: emb.vectors, unavailable: 0, complete: emb.ready && emb.vectors >= emb.chunks, ready: emb.ready } : null,
        },
        running: emb.running !== null ? emb.running : Boolean(emb.next && !emb.ready),
        nextServed: emb.next ? (emb.nextHeld?.code === 'modelNotServed' ? false : true) : null,
        nextHeld: emb.nextHeld,
        lastPass: emb.lastPass,
        stale: emb.stale,
      },
      diary: emb.diary,
      ...(emb.managed ? { service: { managed: true, enabled: emb.serviceEnabled, models: emb.serviceEnabled ? [{ model: emb.active.model }] : [], stale: emb.serviceStale } } : {}),
    });
    if (req.method === 'GET') return json(view());
    if (req.method === 'POST') {
      const act = b.action;
      const scope = b.scope || 'all';
      const incProjects = scope !== 'diary';
      const incDiary = scope !== 'projects';
      if (act === 'service-off') {
        if (!emb.managed) return json({ error: 'Not managed.', code: 'notManaged' }, 409);
        if (emb.next) return json({ error: 'Re-index underway.', code: 'reindexUnderway' }, 409);
        if (emb.previous) return json({ error: 'Finish first.', code: 'finishFirst' }, 409);
        if (emb.diary.next || emb.diary.previous) return json({ error: 'The Diary has not finished its embedding switch.', code: 'finishFirst' }, 409);
        emb.serviceEnabled = false;
        return json({ service: view().service });
      }
      if (act === 'service-switch') {
        if (!emb.managed) return json({ error: 'Not managed.', code: 'notManaged' }, 409);
        if (emb.next) return json({ error: 'Re-index underway.', code: 'reindexUnderway' }, 409);
        if (emb.previous) return json({ error: 'Finish first.', code: 'finishFirst' }, 409);
        if (emb.diary.next || emb.diary.previous) return json({ error: 'Too many models.', code: 'tooManyModels' }, 409);
        const wasOff = !emb.serviceEnabled;
        emb.serviceEnabled = true;
        if (wasOff && b.model === emb.active.model) return json(view());
        const nextTgt = { profile: b.profile || 'embeddinggemma-2', model: b.model || 'Synthetic-Embed-V2', baseUrl: null };
        emb.next = nextTgt;
        emb.diary.next = { profile: nextTgt.profile, model: nextTgt.model, base_url: null };
        emb.vectors = 420;
        emb.ready = false;
        return json(view());
      }
      if (act === 'set-next') {
        const tgt = b.target || {};
        const model = String(tgt.model || '').trim();
        if (!model) return json({ error: 'Model required.' }, 400);
        if (incProjects && model === emb.active.model) {
          return json({ projects: { error: 'Already active.', code: 'alreadyActive', status: 409 } }, 409);
        }
        const nextTgt = { profile: tgt.profile || 'embeddinggemma-2', model, baseUrl: tgt.baseUrl || null };
        if (incProjects) {
          emb.next = nextTgt;
          emb.vectors = 420;
          emb.ready = false;
          emb.running = null;
          emb.nextHeld = null;
          emb.lastPass = null;
        }
        if (incDiary) emb.diary.next = { profile: nextTgt.profile, model: nextTgt.model, base_url: nextTgt.baseUrl };
        return json({ ...(incProjects ? { projects: view().projects } : {}), ...(incDiary ? { diary: emb.diary } : {}) });
      }
      if (act === 'clear-next') {
        if (incProjects) { emb.next = null; emb.ready = false; emb.running = null; emb.nextHeld = null; emb.lastPass = null; }
        if (incDiary) emb.diary.next = null;
        return json({ ...(incProjects ? { projects: view().projects } : {}), ...(incDiary ? { diary: emb.diary } : {}) });
      }
      if (act === 'switch') {
        if (incProjects) {
          if (!emb.next) return json({ projects: { error: 'No re-index underway.', code: 'noNext', status: 409 } }, 409);
          if (!emb.ready) return json({ projects: { error: 'Not finished indexing.', code: 'notReady', status: 409 } }, 409);
          emb.previous = emb.active;
          emb.active = emb.next;
          emb.next = null;
          emb.ready = false;
          emb.running = null;
        }
        if (incDiary && emb.diary.next) {
          emb.diary.previous = emb.diary.active;
          emb.diary.active = emb.diary.next;
          emb.diary.next = null;
        }
        return json({ ...(incProjects ? { projects: view().projects } : {}), ...(incDiary ? { diary: emb.diary } : {}) });
      }
      if (act === 'rollback') {
        if (incProjects) {
          if (!emb.previous) return json({ projects: { error: 'No previous model.', code: 'noPrevious', status: 409 } }, 409);
          emb.active = emb.previous;
          emb.previous = null;
        }
        if (incDiary && emb.diary.previous) {
          emb.diary.active = emb.diary.previous;
          emb.diary.previous = null;
        }
        return json({ ...(incProjects ? { projects: view().projects } : {}), ...(incDiary ? { diary: emb.diary } : {}) });
      }
      if (act === 'finish') {
        if (incProjects) {
          if (!emb.previous) return json({ projects: { error: 'No previous model.', code: 'noPrevious', status: 409 } }, 409);
          emb.previous = null;
        }
        if (incDiary) emb.diary.previous = null;
        return json({ ...(incProjects ? { projects: view().projects } : {}), ...(incDiary ? { diary: emb.diary } : {}) });
      }
      return json({ error: 'Unknown action.' }, 400);
    }
  }
  if (p === '/api/models/reranker') {
    if (USER.role !== 'admin') return json({ error: 'administrator required' }, 403);
    ensureA83cState();
    if (req.method === 'GET') return json(state.a83cReranker);
    if (req.method === 'PUT') {
      if (b.reset === true) {
        state.a83cReranker = { ...state.a83cReranker, enabled: false, choice: null, source: 'deployment' };
        return json(state.a83cReranker);
      }
      const enabled = Boolean(b.enabled);
      const choiceProvided = 'choice' in b;
      const choice = choiceProvided ? (b.choice || null) : state.a83cReranker.choice;
      if (enabled && !choice) return json({ error: 'Choose a reranker.', errorId: 'noReranker' }, 400);
      if (choiceProvided && choice && !state.a83cReranker.options.some((o) => o.id === choice)) {
        return json({ error: 'Unknown reranker.', errorId: 'unknownReranker' }, 400);
      }
      state.a83cReranker = { ...state.a83cReranker, enabled, choice, source: 'admin' };
      return json(state.a83cReranker);
    }
    if (req.method === 'DELETE') {
      state.a83cReranker = { ...state.a83cReranker, enabled: false, choice: null, source: 'deployment' };
      return json(state.a83cReranker);
    }
  }
  if (p === '/api/qa-a83c' && req.method === 'POST') {
    if (b.reset === true) {
      state.a83cEmbed = null;
      state.a83cReranker = null;
      state.a83cDecision = null;
      ensureA83cState();
      state.routingAllowed = (process.env.QA_ROUTING_ALLOWED || 'local,hybrid').split(',').map((s) => s.trim()).filter(Boolean);
      state.routingStoredMode = 'local';
    }
    ensureA83cState();
    if (typeof b.managed === 'boolean') {
      state.a83cEmbed.managed = b.managed;
      const base = typeof b.baseUrl === 'string' && b.baseUrl
        ? b.baseUrl
        : b.managed
          ? 'http://embed-shared.example:8080/v1'
          : 'http://embed-ext.example:8080/v1';
      state.a83cEmbed.baseUrl = base;
      state.a83cEmbed.active = { ...state.a83cEmbed.active, baseUrl: base };
    }
    if (b.diaryNotConfigured === true) {
      state.a83cEmbed.diary = { error: 'The Diary sidecar is not configured.', code: 'notConfigured' };
    } else if ('diaryBaseUrl' in b) {
      state.a83cEmbed.diary = {
        active: { profile: 'nomic-v1', model: state.a83cEmbed.active.model, base_url: b.diaryBaseUrl || null },
        next: null,
        previous: null,
      };
    }
    if (typeof b.serviceStale === 'boolean') state.a83cEmbed.serviceStale = b.serviceStale;
    if (typeof b.ready === 'boolean') {
      state.a83cEmbed.ready = b.ready;
      if (b.ready) state.a83cEmbed.vectors = state.a83cEmbed.chunks;
    }
    if (typeof b.vectors === 'number') state.a83cEmbed.vectors = b.vectors;
    if (typeof b.running === 'boolean' || b.running === null) state.a83cEmbed.running = b.running;
    if (typeof b.stale === 'boolean') state.a83cEmbed.stale = b.stale;
    if ('nextHeld' in b) state.a83cEmbed.nextHeld = b.nextHeld;
    if ('lastPass' in b) state.a83cEmbed.lastPass = b.lastPass;
    if ('decisionMachineUrl' in b) state.a83cDecision.machineUrl = b.decisionMachineUrl || null;
    if (typeof b.routingStoredMode === 'string') state.routingStoredMode = b.routingStoredMode;
    if (Array.isArray(b.routingAllowed)) state.routingAllowed = b.routingAllowed;
    return json({ ok: true });
  }
  if (p === '/api/models/prune-missing' && req.method === 'POST') {
    if (USER.role !== 'admin') return json({ error: 'Administrator access is required.' }, 403);
    const gone = state.models.filter((x) => x.missingFile).map((x) => x.name);
    state.models = state.models.filter((x) => !x.missingFile);
    return json({ removed: gone, kept: [] });
  }
  if (p === '/api/models/inference-budget') {
    if (USER.role !== 'admin') return json({ error: 'Administrator access is required.' }, 403);
    if (req.method === 'PUT') { const v = Number(b.budgetGib); if (!(v >= state.inferenceBudget.minGib && v <= state.inferenceBudget.maxGib)) return json({ error: 'bad', errorId: 'invalidBudget', minGib: state.inferenceBudget.minGib, maxGib: state.inferenceBudget.maxGib }, 400); if (process.env.QA_FAIL_MODELS === '1') return json({ error: 'boom' }, 500); state.inferenceBudget = { ...state.inferenceBudget, budgetGib: v, source: 'admin' }; return json({ ok: true }); }
    return json(state.inferenceBudget);
  }
  if (p === '/api/models/idle-unload') {
    if (USER.role !== 'admin') return json({ error: 'Administrator access is required.' }, 403);
    if (req.method === 'PUT') { state.idleUnload = { ...state.idleUnload, seconds: b.seconds === null ? state.idleUnload.defaultSeconds : Number(b.seconds), source: b.seconds === null ? 'default' : 'setting', applied: false }; return json({ applied: false, apply: { state: 'pending' } }); }
    return json(state.idleUnload);
  }
  if (p === '/api/models/presets/reload' && req.method === 'POST') {
    if (USER.role !== 'admin') return json({ error: 'Administrator access is required.' }, 403);
    const resident = state.models.filter((x) => x.loaded && !x.sidecarProtected).map((x) => x.name);
    if (!b.unload && resident.length) return json({ loaded: resident }, 409);
    if (b.unload) state.models.forEach((x) => { if (!x.sidecarProtected) x.loaded = false; });
    state.idleUnload.applied = true;
    return json({ unloaded: b.unload ? resident : [] });
  }
  if (p === '/api/reasoning-settings') {
    if (req.method === 'PUT') {
      if (USER.role !== 'admin') return json({ error: 'Administrator required' }, 403);
      if (b.default) state.reasoningDefault = b.default;
      if (b.maxEffort) state.reasoningMax = b.maxEffort;
    }
    return json({ default: state.reasoningDefault, maxEffort: state.reasoningMax, effort: state.reasoningDefault, mode: state.reasoningDefault === 'default' ? 'off' : 'real', admin: USER.role === 'admin' }); // "off" at Auto, as the server says it (server-reasoning-settings, mode_for)
  }
  if (p === '/api/routing-default') { if (req.method === 'PUT') state.routingDefault = b.routing; return json({ routing: state.routingDefault, updated: 0 }); }
  if (p === '/api/sampling-settings') { if (req.method === 'PUT') state.sampling = b.enabled; return json({ enabled: state.sampling, admin: true }); }
  if (p === '/api/auto-roles') {
    // Per account, like the server: any signed-in person reads and saves their own roles (the stub keeps one set). QA_ROLE_GONE=code (or smart,vision ...)
    // starts those roles on a model the engine does not serve, so the editor's "gone" warning can be seen; QA_ROLE_MACHINE=smart starts those roles on a model
    // another machine serves (this engine does not list it: a save naming it is refused 400, like the server). QA_FAILED_LOAD=1 adds an installed model whose last
    // load failed (the server still lists and accepts it: only a missing file drops a model).
    const ROLE_IDS = ['fast', 'smart', 'code', 'creative', 'vision'];
    // The names this engine lists: only a missing file drops a model. The system and embedding models are listed but refused for every role with
    // 400 "needs a chat model" (a second check, after the unknown-model one).
    const served = () => state.models.filter((x) => !x.missingFile).map((x) => x.name);
    // The server's rule exactly (noevia-rs model_kind.rs `is_chat_generation_model`): the system model, the embed/rerank name pattern, or an embedding/reranking label; sidecarProtected does not decide it.
    const notChat = (name) => { const x = state.models.find((m) => m.name === name); return !!x && (x.system === true || /embed|rerank/i.test(x.name) || (x.labels || []).some((l) => /^(embedding|embeddings|rerank|reranking|reranker)$/i.test(l))); };
    if (!state.autoRoles) {
      state.autoRoles = { fast: 'Synthetic-Flash', smart: 'Synthetic-27B' };
      for (const r of String(process.env.QA_ROLE_GONE || '').split(',').map((x) => x.trim()).filter((x) => ROLE_IDS.includes(x))) state.autoRoles[r] = `Synthetic-Retired-${r}`;
      for (const r of String(process.env.QA_ROLE_SYSTEM || '').split(',').map((x) => x.trim()).filter((x) => ROLE_IDS.includes(x))) state.autoRoles[r] = 'Synthetic-System-1B';
      for (const r of String(process.env.QA_ROLE_MACHINE || '').split(',').map((x) => x.trim()).filter((x) => ROLE_IDS.includes(x))) state.autoRoles[r] = 'Synthetic-70B-Remote';
    }
    if (req.method === 'PUT') {
      // The server's rules (noevia-rs auto_roles_routes.rs `prepared`): fast and smart are required; an omitted creative keeps its value; an omitted or empty
      // code or vision is cleared; every name must be a model THIS engine lists (a model another machine serves is not in its list), and ONE unknown name
      // refuses the WHOLE save (400 "unknown model(s)").
      if (!b.fast || !b.smart) return json({ error: 'Both fast and smart model names are required.' }, 400);
      const next = { fast: b.fast, smart: b.smart };
      for (const r of ['code', 'vision']) if (b[r]) next[r] = b[r];
      const creative = 'creative' in b ? b.creative : state.autoRoles.creative;
      if (creative) next.creative = creative;
      const unknown = Object.values(next).filter((n) => !served().includes(n));
      if (unknown.length) return json({ error: `unknown model(s): ${[...new Set(unknown)].join(', ')}` }, 400);
      for (const r of ROLE_IDS) if (next[r] && notChat(next[r])) return json({ error: `The ${r} role needs a chat model; ${next[r]} is an embedding, reranking or routing model.` }, 400);
      state.autoRoles = next; state.autoRolesPuts = (state.autoRolesPuts || 0) + 1;
      return json({ configured: true, roles: next });
    }
    // POST /api/qa-roles {moveToMachine:{model, roles:['smart']}} takes a model off this engine and gives it to the 'Garage box' machine while a page is open (as a
    // change elsewhere would), so a Save that still names it is refused 400 and the editor's refreshed view shows it as served by another machine.
    const moved = state.rolesMoved || [];
    const machineRoles = new Set([...moved.flatMap((m) => m.roles), ...ROLE_IDS.filter((r) => state.autoRoles[r] === 'Synthetic-70B-Remote')]);
    const missing = ROLE_IDS.filter((r) => state.autoRoles[r] && !machineRoles.has(r) && !served().includes(state.autoRoles[r]) && state.autoRoles[r] !== 'Synthetic-70B-Remote').map((r) => ({ role: r, model: state.autoRoles[r] }));
    return json({ configured: true, roles: state.autoRoles, missing, machineModels: [{ model: 'Synthetic-70B-Remote', machine: { id: 'qa-m1', name: 'Garage box' }, roles: ROLE_IDS.some((r) => state.autoRoles[r] === 'Synthetic-70B-Remote') ? ROLE_IDS.filter((r) => state.autoRoles[r] === 'Synthetic-70B-Remote') : ['smart'] }, ...moved.map((m) => ({ model: m.model, machine: { id: 'qa-m1', name: 'Garage box' }, roles: m.roles }))] });
  }
  if (p === '/api/qa-roles' && req.method === 'POST') {
    if (b.moveToMachine) { state.models = state.models.filter((x) => x.name !== b.moveToMachine.model); (state.rolesMoved = state.rolesMoved || []).push(b.moveToMachine); }
    return json({ ok: true });
  }
  if (!state.routingAllowed) {
    state.routingAllowed = process.env.QA_ROUTING_ALLOWED
      ? process.env.QA_ROUTING_ALLOWED.split(',').map((s) => s.trim()).filter(Boolean)
      : ['local', 'hybrid', 'cloud'];
  }
  if (p === '/api/routing-mode/allowed' && req.method === 'PUT') {
    if (USER.role !== 'admin') return json({ error: 'Administrator required' }, 403);
    const list = Array.isArray(b.allowed) ? b.allowed : null;
    if (!list || list.some((m) => !['local', 'cloud', 'hybrid'].includes(m))) {
      return json({ error: "allowed must list 'local', 'cloud' and/or 'hybrid'" }, 400);
    }
    state.routingAllowed = ['local', 'cloud', 'hybrid'].filter((m) => list.includes(m));
    return json({ allowed: state.routingAllowed });
  }
  if (p === '/api/routing-mode' && req.method === 'PUT') {
    if (signIns) { signIns.cloudDefault = b.cloud?.providerId || ''; signIns.routingMode = b.mode; }
    if (typeof b.mode === 'string') state.routingStoredMode = b.mode;
  }
  if (p === '/api/routing-mode') {
    const stored = state.routingStoredMode || signIns?.routingMode || 'local';
    const effective = state.routingAllowed.includes(stored) ? stored : 'local';
    return json({ ...(signIns?.cloudDefault ? { cloud: { providerId: signIns.cloudDefault, fast: '', smart: '', code: '' } } : {}), enabled: true, mode: effective, storedMode: stored, whenSensitive: 'ask', allowed: state.routingAllowed, admin: USER.role === 'admin' });
  }
  if (p === '/api/chat-framing/preferences') return json({ autoAccept: false, keepReasoningTraces: true });
  if (p === '/api/chat-framing/suggest' && req.method === 'POST') return process.env.QA_FRAMING === '1' ? json({ frame: { projectId: 'proj-qa1', kind: 'question', tags: ['homelab', 'shares'], links: ['qa-c1'], confirmed: false, source: 'suggested' } }) : json({ frame: null });
  if ((m = /^\/api\/chats\/([^/]+)\/context-window$/.exec(p))) return json({ meter: { historyCount: 2, model: 'Synthetic-27B', limit: 10000, limitSource: 'Configured backend context', used: state.ctxUsed, reserve: 1000, safety: 500, threshold: 8000, parts: [{ name: 'Messages & summary', tokens: Math.max(0, state.ctxUsed - 1100) }, { name: 'Instructions, memory & sources', tokens: 900 }, { name: 'Tools', tokens: 200 }], compactedAt: null, covered: 0, updatedAt: Date.now() } });
  if ((m = /^\/api\/projects\/([^/]+)\/instruction-skills\/manifests$/.exec(p))) return process.env.QA_SKILLS === '1' && m[1] === 'proj-qa1' ? json({ schemaVersion: 1, skills: [{ schemaVersion: 1, id: 'skill_' + 'a'.repeat(32), status: 'enabled', resolvable: true, version: 'b'.repeat(64), name: 'Meal planner', versionLabel: '2', file: 'SKILL.md' }] }) : json({ schemaVersion: 1, skills: [] });
  if (p === '/api/chat-vault-mirror/preferences') return json({ enabled: false, available: true });
  // G9/G10/G12 (see the state above). Every write refuses with 500 when QA_FAIL_CONNECT=1, so the failure sentences can be seen.
  const failWrite = process.env.QA_FAIL_CONNECT === '1' && req.method !== 'GET';
  const ensureA83 = () => {
    if (!state.a83) {
      state.a83 = {
        ncState: 'connected',
        ncAccount: 'qa',
        ncBaseUrl: 'https://cloud.qa.invalid/remote.php/dav',
        ncBoxes: [{ id: 'nextcloud-files', label: 'Nextcloud files', toolCount: 3 }],
        ncPolicyOverride: null,
        ncPolicyFailStatus: 0,
        folderFailStatus: 0,
        tree: {
          '': [
            { name: 'QA', path: 'QA', isDir: true, size: null, ext: '' },
            { name: 'Notes', path: 'Notes', isDir: true, size: null, ext: '' },
            { name: 'Noevia', path: 'Noevia', isDir: true, size: null, ext: '' },
            { name: 'readme.md', path: 'readme.md', isDir: false, size: 120, ext: '.md' },
            { name: 'photo.png', path: 'photo.png', isDir: false, size: 84200, ext: '.png' },
            { name: 'מחשבות_2026.md', path: 'מחשבות_2026.md', isDir: false, size: 310, ext: '.md' },
            { name: 'notes <alpha> & "quotes" [2026].txt', path: 'notes <alpha> & "quotes" [2026].txt', isDir: false, size: 220, ext: '.txt' },
            { name: 'synthetic_very_long_quarterly_report_archive_2026_12_27_draft_review_notes_extra_segment_final_copy.md', path: 'synthetic_very_long_quarterly_report_archive_2026_12_27_draft_review_notes_extra_segment_final_copy.md', isDir: false, size: 640, ext: '.md' },
          ],
          'QA': [{ name: 'Docs', path: 'QA/Docs', isDir: true, size: null, ext: '' }],
          'Noevia': [
            { name: 'Diary', path: 'Noevia/Diary', isDir: true, size: null, ext: '' },
            { name: 'Journal 2027', path: 'Noevia/Journal 2027', isDir: true, size: null, ext: '' },
            { name: 'list.txt', path: 'Noevia/list.txt', isDir: false, size: 40, ext: '.txt' },
          ],
          'Notes': [
            { name: 'Work', path: 'Notes/Work', isDir: true, size: null, ext: '' },
            { name: 'readme.md', path: 'Notes/readme.md', isDir: false, size: 150, ext: '.md' },
            { name: 'medium-hebrew.txt', path: 'Notes/medium-hebrew.txt', isDir: false, size: 350000, ext: '.txt' },
            { name: 'big-log.txt', path: 'Notes/big-log.txt', isDir: false, size: 950000, ext: '.txt' },
            { name: 'broken.txt', path: 'Notes/broken.txt', isDir: false, size: 80, ext: '.txt' },
          ],
        },
        fileContents: {
          'readme.md': { name: 'readme.md', content: '# Synthetic readme\nMade-up notes for QA.', truncated: false },
          'מחשבות_2026.md': { name: 'מחשבות_2026.md', content: 'טקסט בדיקה בעברית לשנת 2026.', truncated: false },
          'notes <alpha> & "quotes" [2026].txt': { name: 'notes <alpha> & "quotes" [2026].txt', content: 'Plain text with <tags> & "quotes".', truncated: false },
          'synthetic_very_long_quarterly_report_archive_2026_12_27_draft_review_notes_extra_segment_final_copy.md': { name: 'synthetic_very_long_quarterly_report_archive_2026_12_27_draft_review_notes_extra_segment_final_copy.md', content: 'Long filename synthetic content.', truncated: false },
          'Noevia/list.txt': { name: 'list.txt', content: 'Item 1\nItem 2', truncated: false },
          'Notes/readme.md': { name: 'readme.md', content: 'Second readme from Notes folder.', truncated: false },
          'Notes/medium-hebrew.txt': { name: 'medium-hebrew.txt', content: 'טקסט בינוני שמתאים במלואו.', truncated: false },
          'Notes/big-log.txt': { name: 'big-log.txt', content: 'First 200000 units of a long synthetic log...', truncated: true },
        },
        failReadPaths: { 'Notes/broken.txt': { status: 502, error: 'storage returned 404' } },
      };
    }
    return state.a83;
  };
  if (p === '/api/qa-a83' && req.method === 'POST') {
    const a83 = ensureA83();
    if (b.storage) state.storage = { ...state.storage, ...b.storage };
    if (typeof b.ncState === 'string') a83.ncState = b.ncState;
    if ('ncAccount' in b) a83.ncAccount = b.ncAccount;
    if ('ncBaseUrl' in b) a83.ncBaseUrl = b.ncBaseUrl;
    if (Array.isArray(b.ncBoxes)) a83.ncBoxes = b.ncBoxes;
    if (Array.isArray(b.ncTools)) state.ncTools = b.ncTools;
    if ('ncPolicyOverride' in b) a83.ncPolicyOverride = b.ncPolicyOverride;
    if (typeof b.ncPolicyFailStatus === 'number') a83.ncPolicyFailStatus = b.ncPolicyFailStatus;
    if (typeof b.folderFailStatus === 'number') a83.folderFailStatus = b.folderFailStatus;
    return json({ ok: true });
  }
  if (p === '/api/connectors') {
    const a83 = ensureA83();
    if (state.drive.state === 'pending' && Date.now() - state.drive.connectAt > 5000) state.drive = { ...state.drive, state: 'connected', email: 'qa.tester@gmail.com', userCode: undefined };
    // An administrator whose Drive is not the backup slot sees only flags (noevia-rs#879), whatever their own Drive's state.
    const slot = state.backupSlot && { unclaimed: state.backupSlot === 'unclaimed', unreadable: state.backupSlot === 'unreadable' };
    const drive = { ...state.drive, backup: USER.role !== 'admin' ? null : slot || (state.drive.state === 'connected' ? state.drive.backup : null) };
    const nc = {
      id: 'nextcloud',
      name: 'Nextcloud',
      configured: a83.ncState !== 'not-configured',
      state: a83.ncState,
      account: a83.ncState === 'connected' || (a83.ncState === 'error' && a83.ncBaseUrl) ? a83.ncAccount : null,
      baseUrl: a83.ncState === 'connected' || (a83.ncState === 'error' && a83.ncBaseUrl) ? a83.ncBaseUrl : null,
      message: '',
      boxes: a83.ncState === 'not-configured' || (a83.ncState === 'error' && !a83.ncBaseUrl) ? [] : a83.ncBoxes,
      tools: a83.ncState === 'not-configured' || (a83.ncState === 'error' && !a83.ncBaseUrl) ? [] : state.ncTools,
    };
    return json({ connectors: [drive, nc] });
  }
  if (p === '/api/connectors/gdrive/connect' && req.method === 'POST') { if (failWrite) return json({ error: 'boom' }, 500); state.drive = { ...state.drive, state: 'pending', connectAt: Date.now(), userCode: 'QA-GDRV-4821', verificationUrl: 'https://www.google.com/device' }; return json(state.drive); }
  if (p === '/api/connectors/gdrive/disconnect' && req.method === 'POST') { if (failWrite) return json({ error: 'boom' }, 500); state.drive = { ...state.drive, state: 'disconnected', email: null, userCode: undefined }; return json(state.drive); }
  if (p === '/api/connectors/gdrive/policy' && req.method === 'PUT') { if (failWrite) return json({ error: 'boom' }, 500); state.drive.tools = state.drive.tools.map((t) => (b.tools.includes(t.name) ? { ...t, mode: b.mode } : t)); return json(state.drive); }
  if (p === '/api/connectors/gdrive/backup-copy' && req.method === 'PUT') { if (USER.role !== 'admin') return json({ error: 'Administrator access is required.' }, 403); state.drive.backup = { ...state.drive.backup, copyEnabled: !!b.enabled }; return json(state.drive); }
  if (p === '/api/connectors/nextcloud/policy' && req.method === 'PUT') {
    const a83 = ensureA83();
    if (failWrite) return json({ error: 'boom' }, 500);
    if (a83.ncPolicyFailStatus) return json({ error: 'raw server policy failure' }, a83.ncPolicyFailStatus);
    const offered = new Set(state.ncTools.map((t) => t.name));
    const wanted = (Array.isArray(b.tools) ? b.tools : []).filter((name) => offered.has(name));
    const mode = b.mode;
    if (!['allow', 'ask', 'block'].includes(mode)) return json({ error: 'invalid policy' }, 400);
    if (wanted.length === 0) return json({ error: 'Choose a tool.' }, 400);
    if (mode === 'allow' && state.ncTools.some((t) => wanted.includes(t.name) && t.write)) return json({ error: 'Write tools cannot be allowed.' }, 400);
    const appliedMode = a83.ncPolicyOverride || mode;
    state.ncTools = state.ncTools.map((t) => (wanted.includes(t.name) ? { ...t, mode: appliedMode } : t));
    return json({ id: 'nextcloud', name: 'Nextcloud', configured: true, state: a83.ncState, account: a83.ncAccount, baseUrl: a83.ncBaseUrl, message: '', boxes: a83.ncBoxes, tools: state.ncTools });
  }
  if (p === '/api/integrations/storage' && req.method === 'PUT') {
    if (failWrite) return json({ error: 'boom' }, 500);
    // The server's rule: without a password the saved one is kept only for the same kind, address and username (S3: bucket and region too).
    const same = (k) => String(b[k] || '').replace(/\/+$/, '') === String(state.storage[k] || '').replace(/\/+$/, '');
    if (b.kind !== 'local' && !b.secret) {
      if (!b.baseUrl || !b.username || !state.storage.secretConfigured) return json({ error: 'server URL, username, and app password are required' }, 400);
      if (!['kind', 'baseUrl', 'username', ...(b.kind === 's3' ? ['bucket', 'region'] : [])].every(same)) return json({ error: 'Enter the password again.', code: 'storageSecretRequired' }, 400);
    }
    state.storage = { kind: b.kind || 'local', baseUrl: b.baseUrl || '', username: b.username || '', corpusRoot: b.corpusRoot || '', bucket: b.bucket || '', region: b.region || '', secretConfigured: b.kind !== 'local' }; return json(state.storage);
  }
  if (p === '/api/integrations/storage/test' && req.method === 'POST') return failWrite ? json({ error: 'boom' }, 500) : json({ ok: true });
  if (p === '/api/integrations/storage/nextcloud/start' && req.method === 'POST') { if (failWrite) return json({ error: 'boom', code: 'nextcloudUnreachable', reason: 'timeout' }, 400); state.ncPolls = 0; return json({ flowId: 'qa-flow-1', loginUrl: 'https://cloud.qa.invalid/index.php/login/v2/flow/qa', expiresAt: Date.now() + 600000 }); }
  if (p === '/api/integrations/storage/nextcloud/poll' && req.method === 'POST') {
    if (++state.ncPolls < 3) { res.writeHead(202, { 'content-type': 'application/json' }); return res.end('{}'); }
    state.storage = { kind: 'nextcloud', baseUrl: 'https://cloud.qa.invalid/remote.php/dav', username: 'qa', corpusRoot: b.corpusRoot || 'Noevia/Diary', secretConfigured: true };
    return json(state.storage);
  }
  if (p === '/api/integrations/storage/nextcloud/cancel' && req.method === 'POST') return json({ cancelled: true });
  if (p === '/api/integrations/storage/folder' && req.method === 'POST') {
    const a83 = ensureA83();
    if (failWrite) return json({ error: 'the storage server could not be reached' }, 502);
    if (a83.folderFailStatus) {
      const httpStatus = a83.folderFailStatus === 409 ? 400 : 502;
      return json({ error: `could not create "${String(b.path || '')}" (${a83.folderFailStatus})` }, httpStatus);
    }
    if (state.storage.kind === 'local') return json({ error: 'no browsable storage connected' }, 400);
    if (state.storage.kind === 's3') return json({ error: 'S3 has no folders — a prefix appears once a file is stored under it' }, 400);
    const raw = String(b.path || '').trim().replace(/^\/+|\/+$/g, '');
    if (!raw || raw.length > 500 || raw.includes('..') || raw === '.' || /\\|\x00/.test(raw)) return json({ error: 'invalid folder path' }, 400);
    const segs = raw.split('/').filter(Boolean);
    const name = segs[segs.length - 1];
    const parent = segs.slice(0, -1).join('/');
    const list = a83.tree[parent] || (a83.tree[parent] = []);
    const exists = list.some((e) => e.isDir && e.name === name);
    if (!exists) {
      list.push({ name, path: raw, isDir: true, size: null, ext: '' });
      if (!a83.tree[raw]) a83.tree[raw] = [];
    }
    return json({ path: raw, existed: exists });
  }
  if (p === '/api/integrations/storage/file' && req.method === 'POST') {
    const a83 = ensureA83();
    if (failWrite) return json({ error: 'Storage reads unavailable' }, 503);
    if (state.storage.kind === 'local') return json({ error: 'no browsable storage connected' }, 400);
    const rel = String(b.path || '').trim().replace(/^\/+|\/+$/g, '');
    if (!rel || rel.includes('..')) return json({ error: 'invalid path' }, 400);
    const fail = a83.failReadPaths[rel];
    if (fail) return json({ error: fail.error }, fail.status);
    const found = a83.fileContents[rel];
    if (!found) {
      if (/\.(png|jpg|pdf|zip)$/i.test(rel)) return json({ error: `"${rel}" is not a supported text file` }, 400);
      return json({ error: 'storage returned 404' }, 502);
    }
    return json(found);
  }
  if ((m = /^\/api\/integrations\/storage\/files(?:\/(.*))?$/.exec(p)) && req.method === 'GET') {
    const a83 = ensureA83();
    if (failWrite) return json({ error: 'Storage is not connected.' }, 503);
    const sub = m[1] ? decodeURIComponent(m[1]).replace(/^\/+|\/+$/g, '') : '';
    return json({ entries: a83.tree[sub] || [] });
  }
  if (p === '/api/integrations/storage') return json(state.storage);
  // UI PR4 harness registry and Always / Ask / Never profile (QA_HARNESSES=1; plan 2026-12-03-9slot-autorouter §3.1 and §3.3).
  if (HARNESSES_ON && p === '/api/code/harnesses' && req.method === 'GET') return json({ harnesses: signIns ? signIns.harnesses || [] : QA_HARNESSES });
  if (HARNESSES_ON && p === '/api/code/policy') {
    // As the server answers with nothing saved (#4089): reading in the project is allowed, everything else asks.
    state.policy = state.policy || Object.fromEntries(POLICY_CATS.map((c) => [c, c === 'read_workspace' ? 'always' : 'ask']));
    if (req.method === 'PUT') {
      const next = b && b.policy;
      // The server's rules: a body that is not a profile, or a write category asked to be always, is refused (400); a missing or unknown value is stored as ask.
      if (!next || typeof next !== 'object' || Array.isArray(next)) return json({ error: 'Send the permissions as { "policy": { ... } }.' }, 400);
      if (POLICY_CATS.some((c) => POLICY_WRITES.has(c) && next[c] === 'always')) return json({ error: 'Writes always ask first, so they cannot be set to Always.' }, 400);
      if (['network', 'mcp_tools'].some((c) => next[c] === 'always')) return json({ error: 'Using the network and connected tools always ask first for now, so they cannot be set to Always.' }, 400);
      state.policy = Object.fromEntries(POLICY_CATS.map((c) => [c, ['always', 'ask', 'never'].includes(next[c]) ? next[c] : 'ask']));
    }
    return json({ policy: state.policy });
  }
  // "Who answers what" slots (QA_SLOTS=1|routing; plan 2026-12-03-9slot-autorouter §1, the real routes in noevia-rs#882). Synthetic models model-a… only.
  // POST /api/qa-slots-bump makes an edit "elsewhere" (generation + 1) so the 409 can be seen; POST /api/qa-slots-damage makes the stored file unreadable.
  if (SLOTS && p === '/api/qa-slots-bump' && req.method === 'POST') { state.slots.generation += 1; return json({ generation: state.slots.generation }); }
  if (SLOTS && p === '/api/qa-slots-damage' && req.method === 'POST') { state.slots.damaged = true; return json({ ok: true }); }
  // POST /api/qa-slots-conflict: Code and documents sits on Everyday answers' card without a slot write (no checks, no generation bump), so both rows read
  // device_conflict, like the server's clash that comes from the defaults (noevia-rs#890 R1).
  if (SLOTS && p === '/api/qa-slots-conflict' && req.method === 'POST') {
    const r = state.slots.stored.code_rag || slotSeed('code_rag');
    state.slots.stored = { ...state.slots.stored, code_rag: { ...r, policy: { ...r.policy, devicePin: 'gpu1' } } };
    return json({ ok: true });
  }
  // QA_PROVIDERS_404=1: the providers routes are missing, as on a server where they are not set up (aiPane stays on): the AI page is then the Library alone.
  if (process.env.QA_PROVIDERS_404 === '1' && (p === '/api/providers/drivers' || p === '/api/providers/status' || p === '/api/providers')) return json({ error: 'not found' }, 404);
  if (AI_PANE && p === '/api/providers/drivers') return json({ drivers: [{ id: 'noevia-engine', label: 'Noevia engine', icon: 'cpu', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: false }, { id: 'openai', label: 'OpenAI', icon: 'cloud', featured: true, defaultBaseUrl: 'https://api.openai.com/v1', defaultPort: null, fields: [], keyRequired: true }, { id: 'openai-compatible', label: 'OpenAI-compatible address', icon: 'server', featured: true, defaultBaseUrl: null, defaultPort: 8000, fields: [], keyRequired: false }] });
  if (AI_PANE && p === '/api/providers/status') return json({ providers: [{ id: 'qa-prov-default', status: 'ready', checkedAt: now, version: '5f60181', versionAdvisory: 'A newer engine build is available on MODELHOST.', models: AI_PANE_ENGINE_MODELS }, { id: 'qa-prov', status: 'ready', checkedAt: now, models: [{ id: 'qa-cloud-chat', kind: 'chat' }] }, { id: 'qa-prov-lan', status: 'warning', checkedAt: now, error: 'Slow response from 10.0.0.42', models: [{ id: 'qa-lan-chat', kind: 'chat' }] }] });
  if (SLOTS && p === '/api/providers/drivers') return json({ drivers: [{ id: 'noevia-engine', label: 'Noevia engine', icon: 'cpu', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: false }, { id: 'openai', label: 'OpenAI-compatible cloud', icon: 'cloud', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: true }] });
  if (SLOTS && p === '/api/providers/status') return json({ providers: [{ id: 'qa-prov-default', status: 'ready', checkedAt: now, models: SLOT_MODELS }, { id: 'qa-prov', status: 'ready', checkedAt: now, models: SLOT_CLOUD_MODELS }] });
  if (SLOTS && (p === '/api/providers/slots' || p.startsWith('/api/providers/slots/'))) {
    const seg = p === '/api/providers/slots' ? null : p.slice('/api/providers/slots/'.length);
    if (seg !== null && (seg === '' || seg.includes('/'))) return json({ error: 'not found' }, 404);
    const target = seg === null ? 'collection' : seg === 'status' ? 'status' : 'one';
    const allow = { collection: 'GET, PUT, DELETE', status: 'GET', one: 'PUT, DELETE' }[target];
    if (!allow.split(', ').includes(req.method)) { res.writeHead(405, { 'content-type': 'application/json', allow }); return res.end(JSON.stringify({ error: 'Method not allowed' })); }
    const admin = USER.role === 'admin';
    if (req.method !== 'GET' && !admin) return json({ error: 'administrator required' }, 403);
    const refuse = (e) => json(e.body, e.status);
    const damaged = () => json({ error: SLOTS_DAMAGED, code: 'slots_damaged' }, 500);
    if (req.method === 'GET') {
      if (state.slots.damaged) return damaged();
      if (target === 'status') return json(slotStatusBody(admin));
      return json(admin ? slotsBody() : memberSlotsBody());
    }
    if (req.method === 'PUT') {
      const w = slotParseWrite(target === 'one' ? seg : null, b);
      if (w.err) return refuse(w.err);
      if (state.slots.damaged) return damaged();
      if (w.generation !== state.slots.generation) return json({ error: 'slots changed', code: 'stale_generation', generation: state.slots.generation }, 409);
      const next = { ...state.slots.stored };
      for (const [slot, patch] of w.patches) next[slot] = slotApply(next[slot] || slotSeed(slot), patch);
      const refused = slotValidate(slotEffective(next), w.patches.map(([slot]) => slot), url.searchParams.get('force') === '1');
      if (refused) return refuse(refused);
      state.slots.stored = next; state.slots.generation += 1;
      return json(slotsBody());
    }
    // DELETE: one slot back to its seed (not re-checked, like the server), or every slot with confirm=all (the file goes; the generation is 0 again).
    const gs = url.searchParams.get('generation');
    if (!/^\d+$/.test(gs || '')) return refuse(slotErr('generation_required', 'generation required'));
    const gen = Number(gs);
    if (target === 'one' && !SLOT_RULE[seg]) return json({ error: 'unknown slot', code: 'unknown_slot', slot: seg }, 400);
    if (target === 'collection' && url.searchParams.get('confirm') !== 'all') return refuse(slotErr('confirm_required', 'confirm=all required'));
    if (state.slots.damaged && target === 'one') return damaged();
    if (!state.slots.damaged && gen !== state.slots.generation) return json({ error: 'slots changed', code: 'stale_generation', generation: state.slots.generation }, 409);
    if (target === 'one') { const next = { ...state.slots.stored }; delete next[seg]; state.slots.stored = next; state.slots.generation += 1; }
    else { state.slots = { generation: 0, stored: {}, damaged: false }; }
    return json(slotsBody());
  }
  // The real route's rules (provider_test_routes.rs, provider_probe.rs): a member is tested only for a row of their own at its own address (403 otherwise); an
  // address typed with no row is tested only when it is loopback, private or a machine's (a public one is 400), so a new public service is saved first and tested by id.
  if (p === '/api/providers/test' && req.method === 'POST') {
    if (failWrite) return json({ error: 'boom' }, 400);
    const saved = b.providerId ? state.providers.find((x) => x.id === b.providerId) : null;
    let own = false;
    try { own = !!saved && new URL(saved.baseUrl).origin === new URL(b.baseUrl).origin; } catch { /* not an address */ }
    if (USER.role !== 'admin' && !own) return json({ error: 'administrator required' }, 403);
    let host = '';
    try { host = new URL(b.baseUrl).hostname; } catch { /* not an address */ }
    const reachableTyped = host === 'localhost' || /^(127\.|10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)/.test(host) || host.startsWith('machine-') || host.endsWith('.lan');
    if (!own && !reachableTyped) return json({ error: 'This address cannot be checked from the server: only loopback, private network and registered machine addresses, or a saved provider\u2019s own address.' }, 400);
    return String(b.baseUrl || '').includes('unreachable') ? json({ error: 'fetch failed' }, 502) : json({ ok: true, models: ['qa-model'] });
  }
  if (p === '/api/providers/chatgpt/models') return json({ models: ['qa-gpt-a', 'qa-gpt-b'] });
  if (p === '/api/providers/chatgpt/device' && req.method === 'POST') { if (failWrite) return json({ error: 'boom' }, 502); state.chatgpt.polls = 0; return json({ loginId: 'qa-login-1', userCode: 'QA-CHATGPT-1234', verificationUrl: 'https://auth.openai.com/codex/device', interval: 1, expiresAt: Date.now() + 600000 }); }
  if (p === '/api/providers/chatgpt/device/poll' && req.method === 'POST') { if (++state.chatgpt.polls < 3) return json({ state: 'pending', interval: 1 }); state.chatgpt = { state: 'connected', account: { email: 'qa.tester@example.com', plan: 'Plus' }, polls: 0 }; return json({ state: 'connected' }); }
  if (p === '/api/providers/chatgpt/device/cancel' && req.method === 'POST') return json({ ok: true });
  if (p === '/api/providers/chatgpt' && req.method === 'DELETE' && signIns) { signIns.old = false; return json({ ok: true }); }
  if (p === '/api/providers/chatgpt' && req.method === 'DELETE') { state.chatgpt = { state: 'disconnected', polls: 0 }; return json({ ok: true }); }
  if (p === '/api/providers/chatgpt') return json({ state: state.chatgpt.state, account: state.chatgpt.account });
  if ((m = /^\/api\/providers\/([^/]+)$/.exec(p)) && req.method === 'DELETE') { state.providers = state.providers.filter((x) => x.id !== m[1]); return json({ ok: true }); }
  // PUT keeps every field left out, as the server does; a typed key is kept only as its masked last four characters.
  if ((m = /^\/api\/providers\/([^/]+)$/.exec(p)) && req.method === 'PUT') {
    const patch = Object.fromEntries(['label', 'baseUrl', 'defaultModel', 'enabled', 'accentColor'].filter((k) => b[k] !== undefined).map((k) => [k, b[k]]));
    if (typeof b.apiKey === 'string' && b.apiKey) patch.apiKeyMasked = `sk-…${b.apiKey.slice(-4)}`;
    state.providers = state.providers.map((x) => (x.id === m[1] ? { ...x, ...patch } : x));
    return json(state.providers.find((x) => x.id === m[1]));
  }
  if (p === '/api/providers' && req.method === 'POST') { if (failWrite) return json({ error: 'boom' }, 500); if (USER.role !== 'admin' && b.shared) return json({ error: 'administrator required for shared providers' }, 403); if (USER.role !== 'admin' && !String(process.env.QA_MEMBER_ORIGINS || '').split(',').includes((() => { try { return new URL(b.baseUrl).origin; } catch { return ''; } })())) return json({ error: 'Provider origin is not approved for member connections; contact an administrator.' }, 400); const row = { id: `qa-prov-${state.providers.length + 1}`, label: b.label, baseUrl: b.baseUrl, defaultModel: b.defaultModel || '', shared: !!b.shared, apiKeyMasked: b.apiKey ? 'sk-…new1' : null }; state.providers = [...state.providers, row]; return json(row); }
  // rs#946: a member gets no address and no masked key on the default and the shared rows (web#315).
  const providerView = (r) => (USER.role === 'admin' || !(r.isDefault || r.shared) ? r : (({ baseUrl, apiKeyMasked, ...rest }) => rest)(r));
  // Like the server: a signed-in subscription adds its own row, so a project can be answered by it.
  if (p === '/api/providers' && signIns?.failProviders) return json({ error: 'boom' }, 500);
  if (p === '/api/providers') return json({ providers: signIns ? [...state.providers, ...signInRows()].map(providerView) : [...(process.env.QA_CHATGPT === '1' ? [...state.providers, { id: 'qa-gpt', label: 'ChatGPT', baseUrl: 'https://chatgpt.invalid', kind: 'chatgpt-oauth' }] : state.providers), ...(CLI_RUNNER && cliRows(USER.username).claude.state === 'signed_in' ? [{ id: 'claude-cli', label: 'Claude', baseUrl: '', kind: 'claude-cli' }] : [])].map(providerView) });
  // ── H1 Spaces and H2 Assistants (QA_SPACES / QA_ASSISTANTS: off = 404 like an older server, fail = 500) ──────────────────────────────────────────────
  const SP = state.spaces, CW = state.specialists;
  const pageRow = (pg) => ({ id: pg.id, title: pg.title, version: pg.version, bytes: Buffer.byteLength(pg.content), createdAt: pg.createdAt, updatedAt: pg.updatedAt, savedBy: pg.savedBy });
  const stale = (version) => json({ error: 'This page changed somewhere else.', code: 'stale_revision', version }, 409);
  if (p === '/api/qa-spaces' && req.method === 'POST') {
    if (b.failNext !== undefined) SP.failNext = b.failNext;
    if (b.externalEdit) { const pg = (SP.pages[b.externalEdit.space] || []).find((x) => x.id === b.externalEdit.page); if (pg) { SP.counter += 1; pg.version = `v${SP.counter}`; if (b.externalEdit.title !== undefined) pg.title = b.externalEdit.title; if (b.externalEdit.content !== undefined) pg.content = b.externalEdit.content; pg.updatedAt = Date.now(); pg.savedBy = 'you'; } }
    if (b.deletePage) SP.pages[b.deletePage.space] = (SP.pages[b.deletePage.space] || []).filter((x) => x.id !== b.deletePage.page);
    return json({ ok: true });
  }
  if (p === '/api/spaces' || p.startsWith('/api/spaces/')) {
    if (process.env.QA_SPACES === 'off') return json({ error: 'not found' }, 404);
    if (process.env.QA_SPACES === 'fail') return json({ error: 'boom' }, 500);
    if (p === '/api/spaces' && req.method === 'GET') return json({ revision: SP.revision, spaces: SP.list });
    if (p === '/api/spaces' && req.method === 'POST') {
      const name = String(b.name || '').trim();
      if (!name || [...name].length > 80) return json({ error: 'bad name', code: 'bad_name' }, 400);
      SP.revision += 1; const space = { id: `sp-${SP.counter += 1}`, name, createdAt: Date.now(), updatedAt: Date.now() };
      SP.list.push(space); SP.pages[space.id] = []; return json({ revision: SP.revision, space }, 201);
    }
    let sm = /^\/api\/spaces\/([^/]+)$/.exec(p);
    if (sm) {
      const space = SP.list.find((x) => x.id === sm[1]);
      if (!space) return json({ error: 'not found', code: 'not_found' }, 404);
      if (b.revision !== undefined && b.revision !== SP.revision) return json({ error: 'stale', code: 'stale_revision', revision: SP.revision }, 409);
      if (req.method === 'PATCH') { space.name = String(b.name || '').trim() || space.name; space.updatedAt = Date.now(); SP.revision += 1; return json({ revision: SP.revision, space }); }
      if (req.method === 'DELETE') {
        if ((SP.pages[space.id] || []).length && !b.withPages) return json({ error: 'not empty', code: 'space_not_empty' }, 409);
        SP.list = SP.list.filter((x) => x.id !== space.id); delete SP.pages[space.id]; SP.revision += 1; return json({ revision: SP.revision });
      }
    }
    sm = /^\/api\/spaces\/([^/]+)\/pages$/.exec(p);
    if (sm) {
      if (!SP.list.find((x) => x.id === sm[1])) return json({ error: 'not found', code: 'not_found' }, 404);
      const pages = SP.pages[sm[1]] || [];
      if (req.method === 'GET') {
        const q = (url.searchParams.get('q') || '').toLowerCase(), limit = Number(url.searchParams.get('limit') || 100);
        const hits = pages.filter((x) => !q || x.title.toLowerCase().includes(q) || x.content.toLowerCase().includes(q)).sort((a, c) => c.updatedAt - a.updatedAt);
        return json({ pages: hits.slice(0, limit).map(pageRow), truncated: hits.length > limit });
      }
      if (req.method === 'POST') {
        const pg = { id: `pg-${SP.counter += 1}`, title: String(b.title || 'Untitled page'), content: String(b.content || ''), version: `v${SP.counter}`, savedBy: 'you', createdAt: Date.now(), updatedAt: Date.now() };
        pages.push(pg); SP.pages[sm[1]] = pages; return json({ page: pageRow(pg) }, 201);
      }
    }
    sm = /^\/api\/spaces\/([^/]+)\/pages\/([^/]+)$/.exec(p);
    if (sm) {
      const pages = SP.pages[sm[1]] || [], pg = pages.find((x) => x.id === sm[2]);
      if (!pg) return json({ error: 'not found', code: 'not_found' }, 404);
      if (req.method === 'GET') return json({ page: pageRow(pg), content: pg.content });
      if (req.method === 'DELETE') { SP.pages[sm[1]] = pages.filter((x) => x.id !== pg.id); return json({ ok: true }); }
      if (req.method === 'PUT') {
        const fail = SP.failNext; SP.failNext = null;
        if (fail === 'save') return json({ error: 'boom' }, 500);
        if (fail === 'save-409') { SP.counter += 1; pg.version = `v${SP.counter}`; pg.content = 'Written somewhere else while you were typing.'; return stale(pg.version); }
        if (b.version !== pg.version) return stale(pg.version);
        if (Buffer.byteLength(String(b.content || '')) > 512 * 1024) return json({ error: 'too large', code: 'page_too_large' }, 413);
        SP.counter += 1; pg.title = String(b.title); pg.content = String(b.content); pg.version = `v${SP.counter}`; pg.updatedAt = Date.now(); pg.savedBy = 'you';
        return json({ page: pageRow(pg), changed: true });
      }
    }
    return json({ error: 'not found' }, 404);
  }
  if (p === '/api/specialists' || p.startsWith('/api/specialists/')) {
    if (process.env.QA_ASSISTANTS === 'off') return json({ error: 'not found' }, 404);
    if (process.env.QA_ASSISTANTS === 'fail') return json({ error: 'boom' }, 500);
    if (p === '/api/specialists' && req.method === 'GET') return json({ revision: CW.revision, specialists: CW.list });
    if (p === '/api/specialists' && req.method === 'POST') {
      const name = String(b.name || '').trim();
      if (!name) return json({ error: 'bad name', code: 'bad_name' }, 400);
      CW.revision += 1; SP.counter += 1;
      // Like noevia-rs: the server makes the hidden backing project and the conversation with the record, and names them after its id.
      const id = `asst-${SP.counter}`, projectId = `specialist-${id}`, chatId = `specialist-chat-${id}`;
      const specialist = { id, name, glyph: String(b.glyph || ''), tint: String(b.tint || ''), brief: String(b.brief || ''), projectId, chatId, spaces: b.spaces || [], defaultSpace: b.defaultSpace || null, toolboxes: [], createdAt: Date.now(), updatedAt: Date.now() };
      CW.list.push(specialist); return json({ revision: CW.revision, specialist }, 201);
    }
    const cm = /^\/api\/specialists\/([^/]+)$/.exec(p);
    if (cm) {
      const cw = CW.list.find((x) => x.id === cm[1]);
      if (!cw) return json({ error: 'not found', code: 'not_found' }, 404);
      if (req.method === 'GET') return json({ revision: CW.revision, specialist: cw });
      if (b.revision !== undefined && b.revision !== CW.revision) return json({ error: 'stale', code: 'stale_revision', revision: CW.revision }, 409);
      if (req.method === 'PATCH') { const { revision: _r, ...changes } = b; Object.assign(cw, changes, { updatedAt: Date.now() }); CW.revision += 1; return json({ revision: CW.revision, specialist: cw }); }
      if (req.method === 'DELETE') { CW.list = CW.list.filter((x) => x.id !== cw.id); CW.revision += 1; return json({ revision: CW.revision }); }
    }
    return json({ error: 'not found' }, 404);
  }
  if (p === '/api/toolboxes' && req.method === 'GET') return json({ toolboxes: [{ id: 'web-search', label: 'Web search', description: 'Search the web', source: 'builtin', inApp: true, toolCount: 1, estTokens: 200 }, { id: 'nextcloud-files', label: 'Nextcloud files', description: 'Read and write files', source: 'builtin', inApp: true, toolCount: 3, estTokens: 600 }], mcp: { enabled: false } });
  // E5 storage health and the old-Diary copy (synthetic). down: the status read and every Diary write answer 503.
  if (p === '/api/diary/storage-status' && req.method === 'GET') {
    const ds = state.diaryStorage;
    if (ds.health === 'down') return json({ error: 'The Diary storage is down.', code: 'diaryUnavailable' }, 503);
    if (ds.health === 'slow') await new Promise((r) => setTimeout(r, 3500));
    return json({ mode: ds.mode, backup: ds.health === 'backup-failed' ? 'failed' : ds.backup, lastBackedUp: ds.mode === 'managed' ? Math.floor((Date.now() - 3600000) / 1000) : null });
  }
  if (p === '/api/diary/storage-import' && req.method === 'POST') {
    const ds = state.diaryStorage;
    if (ds.mode !== 'legacy') return json({ error: 'This Diary already lives in Noevia.' }, 409);
    const files = [{ path: 'Entries/2026-11-20.md', bytes: 120, sha256: 'a' }, { path: 'Entries/2026-10-31.md', bytes: 95, sha256: 'b' }, { path: 'MEMORY.md', bytes: 300, sha256: 'c' }];
    if (!b.fingerprint) return json({ fingerprint: 'qa-fp-1', fileCount: files.length, bytes: files.reduce((n, f) => n + f.bytes, 0), files });
    if (b.fingerprint !== 'qa-fp-1') return json({ error: 'The files changed since you looked. Look again.' }, 409);
    ds.importCalls += 1; ds.mode = 'managed'; state.storage = { ...state.storage, kind: 'nextcloud' };
    return json({ ok: true, fileCount: files.length });
  }
  // E7 Diary connectors and E4 the Diary's extra attachments (synthetic). A connector's credential comes back once, on creation.
  if (p === '/api/profile/diary-connectors' && req.method === 'GET') return json({ connectors: state.diaryConnectors });
  if (p === '/api/profile/diary-connectors' && req.method === 'POST') {
    const c = { id: `dc-${++state.diaryConnectorSeq}`, name: String(b.name || '').slice(0, 80), createdAt: Date.now() };
    state.diaryConnectors.push(c);
    return json({ id: c.id, token: 'qa-connector-credential-5x9k2m7q' });
  }
  if ((dm = /^\/api\/profile\/diary-connectors\/([^/]+)$/.exec(p)) && req.method === 'DELETE') { state.diaryConnectors = state.diaryConnectors.filter((c) => c.id !== dm[1]); return json({ ok: true }); }
  if (p === '/api/diary/context' && req.method === 'GET') return json({ project: state.diaryExtras });
  if (p === '/api/diary/context' && req.method === 'POST') {
    state.diaryExtras = state.diaryExtras || { id: 'diary-extras', name: 'Diary extras', goal: '', instructions: '', memories: [], routing: 'auto', toolboxes: ['core'], projectFolder: 'Noevia/Diary extras',
      files: [{ name: 'Noevia/Diary extras/reading-notes.md', source: 'upload', attachment: { id: 'a1', bytes: 900, group: 'Text', state: 'extracted' } }] };
    return json({ project: state.diaryExtras });
  }
  if ((dm = /^\/api\/projects\/diary-extras\/files$/.exec(p)) && req.method === 'DELETE' && state.diaryExtras) { state.diaryExtras.files = state.diaryExtras.files.filter((f) => f.name !== b.path); return json({ ok: true }); }
  // E6 the Diary's files: a tree (one folder per read), Trash with Restore, whole-Diary ZIP export and ZIP import into a new folder (synthetic).
  if (p === '/api/diary/files' && req.method === 'GET') {
    const dir = url.searchParams.get('path') || '';
    const prefix = dir ? `${dir}/` : '';
    const seen = new Map();
    for (const f of Object.keys(state.diary.files)) {
      if (!f.startsWith(prefix)) continue;
      const rest = f.slice(prefix.length), slash = rest.indexOf('/');
      if (slash === -1) seen.set(f, { path: f, name: rest, isDir: false });
      else seen.set(prefix + rest.slice(0, slash), { path: prefix + rest.slice(0, slash), name: rest.slice(0, slash), isDir: true });
    }
    if (state.diaryStorage.health === 'down') return json({ error: 'The Diary storage is down.', code: 'diaryUnavailable' }, 503);
    return json({ files: [...seen.values()] });
  }
  if (p === '/api/diary/workspace-trash' && req.method === 'GET') return json({ records: state.diary.trash.map(({ content: _c, ...r }) => r), next: null });
  if (p === '/api/diary/workspace-trash' && req.method === 'POST') {
    if (state.diaryStorage.mode !== 'managed') return json({ error: 'Trash is only available for Noevia’s own storage.' }, 409);
    if (b.action === 'trash') {
      if (/^Entries\/\d{4}-\d{2}-\d{2}\.md$|^INDEX\.md$/.test(b.path || '')) return json({ error: 'Diary capture files and the Diary index cannot be moved to Trash.' }, 409);
      const f = state.diary.files[b.path];
      if (!f || f.version !== b.version) return json({ error: 'That file changed. Open it again before moving it to Trash.' }, 409);
      delete state.diary.files[b.path];
      const rec = { id: b.id, path: b.path, version: b.version, state: 'trashed', trashedAt: Math.floor(Date.now() / 1000) };
      if (!state.diary.trash.some((r) => r.id === b.id)) state.diary.trash.push({ ...rec, content: f.content });
      return json(rec);
    }
    if (b.action === 'restore') {
      const rec = state.diary.trash.find((r) => r.id === b.id);
      if (!rec) return json({ error: 'That item is not in the Trash.' }, 404);
      if (state.diary.files[rec.path]) return json({ error: 'A file is already at the original path, so it cannot be restored.' }, 409);
      state.diary.counter += 1;
      state.diary.files[rec.path] = { content: rec.content, version: `v${state.diary.counter}` };
      rec.state = 'restored';
      return json({ id: rec.id, path: rec.path, version: rec.version, state: 'restored', trashedAt: rec.trashedAt });
    }
  }
  if (p === '/api/diary/workspace-export' && req.method === 'GET') { res.writeHead(200, { 'content-type': 'application/zip' }); return res.end(zipStored('Garden plan.md', state.diary.files['Garden plan.md'].content)); }
  if (p === '/api/diary/workspace-import' && req.method === 'POST') {
    if (state.diaryStorage.mode !== 'managed') return json({ error: 'Import is only available for Noevia’s own storage.' }, 409);
    const name = String(url.searchParams.get('name') || '').trim();
    const taken = Object.keys(state.diary.files).some((f) => f.startsWith(`Imports/${name}/`));
    if (url.searchParams.get('action') === 'apply') {
      if (taken) return json({ error: 'That folder name is already taken.' }, 409);
      state.diary.counter += 1;
      state.diary.files[`Imports/${name}/Imported note.md`] = { content: '# Imported note\n\nSynthetic.\n', version: `v${state.diary.counter}` };
      return json({ fileCount: 1, destination: `Imports/${name}` });
    }
    return json({ fingerprint: 'qa-zip-1', destination: `Imports/${name}`, fileCount: 1, bytes: 120, files: ['Imported note.md'], directories: [], conflicts: taken ? [`Imports/${name}`] : [], duplicates: [] });
  }
  if (p === '/api/diary/source' && req.method === 'GET') {
    const ids = [...new Set([...(TALK ? Object.keys(TALK.st.days).map((d) => `Entries/${d}.md`) : []), ...Object.keys(state.diary.files)].map((f) => /^Entries\/(\d{4}-\d{2})-\d{2}\.md$/.exec(f)).filter(Boolean).map((m) => m[1]))].sort().reverse();
    return json({ source: 'synthetic', months: ids.map((id) => ({ id, label: new Date(`${id}-01T12:00:00`).toLocaleDateString('en-US', { month: 'long', year: 'numeric' }) })) });
  }
  if (p === '/api/diary/on-this-day' && req.method === 'GET') {
    // Synthetic: the saved days that share today's month and day (in the zone the page names) with an earlier year.
    if (process.env.QA_DIARY_OTD === 'fail') return json({ error: 'The Diary is unavailable right now. Try again shortly.', code: 'diaryUnavailable' }, 503);
    let zone = url.searchParams.get('tz') || 'UTC';
    try { new Intl.DateTimeFormat('en-US', { timeZone: zone }); } catch { return json({ error: 'Unknown time zone' }, 400); }
    const [y, m, d] = new Intl.DateTimeFormat('en-CA', { timeZone: zone, year: 'numeric', month: '2-digit', day: '2-digit' }).format(new Date()).split('-');
    const entries = Object.keys(state.diary.files).map((f) => /^Entries\/((\d{4})-(\d{2})-(\d{2}))\.md$/.exec(f)).filter((x) => x && x[3] === m && x[4] === d && Number(x[2]) < Number(y)).sort((a, b) => b[1].localeCompare(a[1])).map((x) => ({
      year: Number(x[2]), day: x[1],
      excerpt: state.diary.files[x[0]].content.replace(/^#.*\n/, '').replace(/\s+/g, ' ').trim().slice(0, 200),
    }));
    return json({ today: `${y}-${m}-${d}`, timezone: zone, entries });
  }
  if (p === '/api/diary/today' && req.method === 'GET') {
    const month = url.searchParams.get('month') || '';
    const todayLog = Object.keys(state.diary.files).filter((f) => f.startsWith(`Entries/${month}-`)).sort().map((f) => state.diary.files[f].content).join('\n');
    return json({ todayLog, standing: '' });
  }
  if (p === '/api/diary/file' && req.method === 'POST') {
    const f = state.diary.files[b.path];
    return json({ path: b.path, content: f ? f.content : null, version: f ? f.version : null });
  }
  if (p === '/api/diary/file' && req.method === 'PUT') {
    const fail = state.diary.failNext || (state.diaryStorage.health === 'down' ? 'unavailable' : null); state.diary.failNext = null;
    if (fail === 'unavailable') return json({ error: 'The Diary is down.', code: 'diaryUnavailable', saved: false }, 503);
    if (fail === 'unavailable-unsure') return json({ error: 'The Diary is down.', code: 'diaryUnavailable' }, 503);
    if (fail === 'storage-login') return json({ error: 'rejected', code: 'storageLoginRejected' }, 424);
    const cur = state.diary.files[b.path];
    if ((cur ? cur.version : null) !== (b.version ?? null)) return json({ error: `${b.path} changed. Compare the stored version before saving.` }, 409);
    state.diary.counter += 1;
    state.diary.files[b.path] = { content: String(b.content ?? ''), version: `v${state.diary.counter}` };
    return json({ path: b.path, content: state.diary.files[b.path].content, version: state.diary.files[b.path].version });
  }
  if (p === '/api/qa-diary' && req.method === 'POST') {
    if (TALK && b.talk) { if (b.talk.next) TALK.st.next.push(...b.talk.next); Object.assign(TALK.st.days, b.talk.days); for (const r of b.talk.records || []) TALK.st.records.set(r.id, r); if (b.talk.slow !== undefined) TALK.st.slow = b.talk.slow; if (b.talk.first !== undefined) TALK.st.first = b.talk.first; }
    if (b.failNext !== undefined) state.diary.failNext = b.failNext;
    if (b.storage !== undefined) { const h = b.storage; state.diaryStorage.health = ['down', 'slow', 'backup-failed'].includes(h) ? h : 'ok'; if (h === 'legacy') { state.diaryStorage.mode = 'legacy'; state.storage = { ...state.storage, kind: 'local' }; } else if (h === 'ok') state.diaryStorage.mode = 'managed'; }
    if (b.externalEdit) { state.diary.counter += 1; state.diary.files[b.externalEdit.path] = { content: b.externalEdit.content, version: `v${state.diary.counter}` }; }
    return json({ ok: true });
  }
  if (p === '/api/qa-agents' && req.method === 'GET') return json({ flags: state.agentsFlags, log: state.agentsLog, now: Date.now() });
  if (p === '/api/qa-agents' && req.method === 'POST') {
    const { addApproval, setPaused, resetLog, releaseBusy, ...flags } = b;
    if (resetLog) state.agentsLog = { list: [], detail: [], errors: [] };
    // holdBusy keeps new runs queued with reason 'busy'; releaseBusy lets the held runs go (queued -> running -> done).
    if (releaseBusy) { state.agentsFlags.holdBusy = false; for (const r of state.agentsRuns) if (r.hold) { r.hold(); r.hold = null; r.reason = null; } }
    Object.assign(state.agentsFlags, flags);
    if (setPaused !== undefined) state.agentsSettings.paused = !!setPaused;
    // S1 never emits approvals; this injects one so the "not available yet" path can be clicked (the approvals route 404s).
    if (addApproval) state.agentsFeed.unshift({ id: 'abcdefabcdefabcdefabcdefabcdef12', kind: 'approval', channel: 'brief', title: 'QA approval', createdAt: Date.now(), readAt: null, dismissedAt: null, agent: 'Noevia agent', action: 'restart worker', detail: 'Injected by the stub.', approval: { id: 'qa-ap-1', state: 'open' } });
    return json({ ok: true, flags: state.agentsFlags });
  }
  if (p.startsWith('/api/agents/') || p === '/api/agents' || p === '/api/channels' || p.startsWith('/api/channels/')) {
    const mode = process.env.AGENTS_BACKEND || '';
    // Off or not allowed: every agents path is the same 404 as any unknown path (contract).
    // QA_AGENTS_MEMBERS=1 opens the synthetic agent states to every signed-in account, so a member with Agents access can be tested.
    if (mode !== '1' || (AGENT_STATES && (!state.signedIn || (USER.id !== 'u-qa' && process.env.QA_AGENTS_MEMBERS !== '1')))) return json({ error: 'not found' }, 404);
    if (state.agentsFlags.fail500) { if (req.method === 'GET' && p === '/api/agents/summary') state.agentsLog.errors.push(Date.now()); return json({ error: 'internal error' }, 500); }
    const hex = () => [...Array(32)].map(() => Math.floor(Math.random() * 16).toString(16)).join('');
    const sinceParam = Number(url.searchParams.get('since'));
    if (AGENT_STATES && (m = /^\/api\/agents\/approvals\/([^/]+)$/.exec(p))) {
      if (req.method !== 'POST') { res.setHeader('Allow', 'POST'); return json({ error: 'method not allowed' }, 405); }
      if (!b || Array.isArray(b) || Object.keys(b).some((k) => k !== 'choice') || !['approve', 'reject'].includes(b.choice)) return json({ error: 'bad body', code: 'bad_body' }, 400);
      const item = state.agentsFeed.find((f) => f.approval?.id === m[1]);
      if (!item) return json({ error: 'not found' }, 404);
      // First decision wins. Denied, expired and repeated decisions never reopen an approval.
      if (item.approval.state === 'open') {
        item.approval.state = b.choice === 'approve' ? 'approved' : 'rejected';
        const run = state.agentsRuns.find((r) => r.id === item.runId);
        if (run) { run.state = b.choice === 'approve' ? 'running' : 'cancelled'; run.bucket = b.choice === 'approve' ? 'active' : 'finished'; }
      }
      return json({ state: item.approval.state });
    }
    if (p === '/api/agents/summary' && req.method === 'GET') {
      const t = Date.now();
      const since = Number.isFinite(sinceParam) && sinceParam > 0 ? sinceParam : t - 12 * 3600000;
      state.agentsSinceSeen = since;
      const live = state.agentsRuns.filter((r) => !r.archived);
      const running = live.filter((r) => r.state === 'running').length;
      const waiting = live.filter((r) => r.state === 'queued' || r.state === 'needs-input').length;
      const feed = state.agentsFeed.filter((f) => !f.dismissedAt);
      const sinceItems = feed.filter((f) => f.createdAt >= since);
      const latest = state.agentsRuns.slice().sort((x, y) => y.createdAt - x.createdAt)[0];
      return json({
        needsYou: live.filter((r) => r.state === 'needs-input').length,
        unread: feed.filter((f) => !f.readAt).length,
        running,
        since,
        away: {
          finished: state.agentsRuns.filter((r) => r.bucket === 'finished' && r.createdAt + r.elapsedMs >= since).length,
          outputs: sinceItems.filter((f) => f.kind === 'briefing').length,
          needs: 0,
          lines: sinceItems.slice(0, 5).map((f) => f.title),
        },
        agent: { name: 'Noevia agent', status: running ? 'running' : waiting ? 'waiting' : 'idle', last: latest ? latest.createdAt + latest.elapsedMs : null },
      });
    }
    if (p === '/api/agents/feed' && req.method === 'GET') {
      const ch = (url.searchParams.get('channel') || '').trim().toLowerCase();
      const before = Number(url.searchParams.get('before')) || Infinity;
      const limit = Number(url.searchParams.get('limit') || 50);
      const all = state.agentsFeed.filter((f) => (!ch || f.channel === ch) && !f.dismissedAt && f.createdAt < before).sort((x, y) => y.createdAt - x.createdAt);
      const items = all.slice(0, limit);
      return json(items.length === limit && all.length > limit ? { items, next: items[items.length - 1].createdAt } : { items });
    }
    if (p === '/api/agents/outputs' && req.method === 'GET') {
      const limit = Number(url.searchParams.get('limit') || 24);
      const outputs = state.agentsFeed
        .filter((f) => !f.dismissedAt && (f.kind === 'briefing' || f.kind === 'output'))
        .sort((x, y) => y.createdAt - x.createdAt)
        .slice(0, limit);
      return json({ outputs });
    }
    if ((m = /^\/api\/agents\/feed\/([^/]+)\/(read|dismiss)$/.exec(p)) && req.method === 'POST') {
      const item = state.agentsFeed.find((f) => f.id === m[1]);
      if (!item) return json({ error: 'not found' }, 404);
      const t = Date.now();
      if (!item.readAt) item.readAt = t;
      if (m[2] === 'dismiss' && !item.dismissedAt) item.dismissedAt = t;
      state.agentsCalls = (state.agentsCalls || []).concat(`${m[2]}:${m[1]}`);
      return json({ ok: true });
    }
    if (p === '/api/agents/feed/messages' && req.method === 'GET') {
      if (!state.agentsFeedMessages) state.agentsFeedMessages = [];
      const ch = (url.searchParams.get('channel') || '').trim().toLowerCase();
      const limit = Number(url.searchParams.get('limit') || 50);
      const msgs = state.agentsFeedMessages
        .filter((msg) => (msg.channel || '') === ch)
        .sort((x, y) => x.createdAt - y.createdAt)
        .slice(-limit);
      return json({ messages: msgs });
    }
    if (p === '/api/agents/feed/reply' && req.method === 'POST') {
      if (!state.agentsFeedMessages) state.agentsFeedMessages = [];
      if (!state.agentsChannelSteers) state.agentsChannelSteers = [];
      if (!state.agentsFeedProposals) state.agentsFeedProposals = [];
      if (!state.agentsChannels) {
        state.agentsChannels = [
          {
            id: 'ch_qa_ops', name: 'ops', createdAt: Date.now() - 86400000,
            projectId: 'chanproj_ch_qa_ops', memoryNamespace: 'chan:qa:ch_qa_ops',
            personaPrompt: 'Monitor synthetic health and storage backups.', workerLane: 'lane_ch_qa_ops',
          },
          {
            id: 'ch_qa_research', name: 'research', createdAt: Date.now() - 43200000,
            projectId: 'chanproj_ch_qa_research', memoryNamespace: 'chan:qa:ch_qa_research',
            personaPrompt: 'Summarise synthetic notes and open questions.', workerLane: 'lane_ch_qa_research',
          },
        ];
      }
      const text = typeof b.text === 'string' ? b.text.trim() : '';
      if (!text) return json({ error: 'Reply text is required.', code: 'bad_text' }, 400);
      const rawCh = typeof b.channel === 'string' ? b.channel.trim().toLowerCase() : '';
      if (rawCh && (rawCh.length > 40 || !/^[a-z0-9_-]+$/.test(rawCh) || ['brief', 'tasks', 'all', 'everything'].includes(rawCh))) {
        return json({ error: 'Invalid channel name.', code: 'bad_channel' }, 400);
      }
      const scopeCh = rawCh ? state.agentsChannels.find((c) => c.name === rawCh) : null;
      if (rawCh && !scopeCh) return json({ error: 'Channel not found.', code: 'channel_not_found' }, 404);
      const scopeName = scopeCh ? scopeCh.name : '';
      const zone = typeof b.timezone === 'string' && b.timezone.trim()
        ? b.timezone.trim()
        : (typeof b.clientTimeZone === 'string' && b.clientTimeZone.trim() ? b.clientTimeZone.trim() : 'UTC');
      const now = Date.now();
      const lower = text.toLowerCase();
      // Rule 2: Conversational schedule reply ALWAYS asks first and writes zero schedules.
      const schedMatch = /^(?:move my (?:daily )?brief to|reschedule my (?:daily )?brief to|change my (?:daily )?brief to|set my (?:daily )?brief to|daily brief|weekdays at|every day at)\b/i.test(text);
      if (schedMatch) {
        const isBrief = /\bbrief\b/i.test(text);
        if (scopeCh && isBrief) {
          return json({ error: 'Your daily brief is global. Switch to Everything to change its schedule.', code: 'brief_global_only' }, 400);
        }
        const taskPart = isBrief ? null : text.replace(/^(?:weekdays|every day)\s+at\s+\d{1,2}(?::\d{2})?\s*(?:am|pm)?\s*,?\s*/i, '').trim();
        if (isBrief || taskPart) {
          const isWeekdays = /\bweekdays?\b/i.test(text);
          const timeMatch = /(\d{1,2})(?::(\d{2}))?\s*(am|pm)?/i.exec(text);
          let hour = timeMatch ? Number(timeMatch[1]) : 8;
          const minute = timeMatch && timeMatch[2] ? Number(timeMatch[2]) : 0;
          const ampm = timeMatch && timeMatch[3] ? timeMatch[3].toLowerCase() : '';
          if (ampm === 'pm' && hour < 12) hour += 12;
          if (ampm === 'am' && hour === 12) hour = 0;
          const rule = `${minute} ${hour} * * ${isWeekdays ? '1-5' : '*'}`;
          const h12 = hour % 12 === 0 ? 12 : hour % 12;
          const suffix = hour < 12 ? 'AM' : 'PM';
          let tzAbbr = zone;
          try {
            const parts = new Intl.DateTimeFormat('en-US', { timeZone: zone, timeZoneName: 'short' }).formatToParts(new Date(now));
            tzAbbr = parts.find((pt) => pt.type === 'timeZoneName')?.value || zone;
          } catch { /* keep zone */ }
          const desc = `${isWeekdays ? 'Weekdays' : 'Every day'} at ${String(hour).padStart(2, '0')}:${String(minute).padStart(2, '0')}`;
          const localTime = `${isWeekdays ? 'Weekdays' : 'Every day'} at ${h12}:${String(minute).padStart(2, '0')} ${suffix} ${tzAbbr}`;
          const scopeNote = !isBrief && scopeName ? ` in #${scopeName}` : '';
          const localConfirmation = `${localTime}${scopeNote}: ${isBrief ? 'your daily brief' : `"${taskPart}"`}.`;
          const proposalId = `sp_${hex().slice(0, 12)}`;
          const proposal = {
            id: proposalId,
            status: 'pending',
            kind: isBrief ? 'brief' : 'task',
            task: taskPart || null,
            rule,
            timezone: zone,
            channel: scopeName || undefined,
            description: desc,
            nextRunAt: now + 3600 * 1000,
            nextRun: localTime,
            method: 'rules',
            needsConfirmation: true,
            confirmation: localConfirmation,
            localConfirmation,
          };
          const userMessage = { id: `fm_${hex().slice(0, 12)}`, channel: scopeName, role: 'user', body: text, action: '', runId: null, targetChannel: scopeName || null, createdAt: now };
          const replyMessage = { id: `fm_${hex().slice(0, 12)}`, channel: scopeName, role: 'agent', body: localConfirmation, action: 'schedule_proposal', runId: null, targetChannel: scopeName || null, proposal, createdAt: now + 1 };
          state.agentsFeedMessages.push(userMessage, replyMessage);
          state.agentsFeedProposals.push({ id: proposalId, messageId: replyMessage.id, channel: scopeName, kind: proposal.kind, task: proposal.task, rule, timezone: zone, status: 'pending' });
          return json({ action: 'schedule_proposal', needsConfirmation: true, proposalId, proposal, channel: scopeName || null, userMessage, replyMessage });
        }
      }
      // Rule 1: Replies inside a #channel stay strictly in that channel; Everything scans all #tokens for a known channel.
      let targetCh = scopeCh;
      if (!targetCh) {
        const re = /(?:^|\s|\()#([a-z0-9_-]{1,40})\b/gi;
        let hit;
        while ((hit = re.exec(text)) !== null) {
          const found = state.agentsChannels.find((c) => c.name === hit[1].toLowerCase());
          if (found) { targetCh = found; break; }
        }
      }
      const targetName = targetCh ? targetCh.name : null;
      const activeLookup = targetName || 'tasks';
      const activeRun = state.agentsRuns.find((r) => !r.archived && (r.state === 'running' || r.state === 'queued') && r.channel === activeLookup);
      const explicitSteer = ['hold off', 'wait until', 'focus on', 'instead', 'actually', 'skip ', 'steer ', 'switch to '].some((c) => lower.includes(c));
      if (activeRun && (scopeCh || explicitSteer)) {
        const steerId = `st_${hex().slice(0, 12)}`;
        const workerLane = targetCh ? targetCh.workerLane : 'lane_tasks';
        state.agentsChannelSteers.push({ id: steerId, channel: activeLookup, workerLane, runId: activeRun.id, instruction: text, createdAt: now });
        const userMessage = { id: `fm_${hex().slice(0, 12)}`, channel: scopeName, role: 'user', body: text, action: '', runId: activeRun.id, targetChannel: targetName, createdAt: now };
        const replyMessage = { id: `fm_${hex().slice(0, 12)}`, channel: scopeName, role: 'agent', body: 'Queued your update for the active run.', action: 'steer', runId: activeRun.id, targetChannel: targetName, createdAt: now + 1 };
        state.agentsFeedMessages.push(userMessage, replyMessage);
        return json({ action: 'steer', steerable: true, runId: activeRun.id, steerId, channel: activeLookup, userMessage, replyMessage });
      }
      const runId = hex();
      state.agentsRuns.unshift({
        id: runId, kind: 'task', title: text.slice(0, 80), state: 'queued', bucket: 'active',
        channel: targetName || 'tasks', createdAt: now, startedAt: now, elapsedMs: 0,
        archived: false, steps: [{ id: 's1', name: 'Starting', state: 'queued', detail: text.slice(0, 60) }],
      });
      const userMessage = { id: `fm_${hex().slice(0, 12)}`, channel: scopeName, role: 'user', body: text, action: '', runId, targetChannel: targetName, createdAt: now };
      const replyMessage = { id: `fm_${hex().slice(0, 12)}`, channel: scopeName, role: 'agent', body: 'Started task.', action: 'task', runId, targetChannel: targetName, createdAt: now + 1 };
      state.agentsFeedMessages.push(userMessage, replyMessage);
      return json({ action: 'task', runId, channel: targetName, userMessage, replyMessage }, 202);
    }
    if ((m = /^\/api\/agents\/feed\/proposals\/([^/]+)\/(confirm|cancel)$/.exec(p)) && req.method === 'POST') {
      if (!state.agentsFeedProposals) state.agentsFeedProposals = [];
      if (!state.agentsSchedules) state.agentsSchedules = [];
      const prop = state.agentsFeedProposals.find((x) => x.id === m[1]);
      if (!prop) return json({ error: 'Schedule proposal not found.', code: 'proposal_not_found' }, 404);
      if (prop.status !== 'pending') {
        return json({ error: 'This schedule proposal has already been decided.', code: 'proposal_already_decided', status: prop.status }, 409);
      }
      const msg = (state.agentsFeedMessages || []).find((x) => x.id === prop.messageId);
      if (m[2] === 'cancel') {
        prop.status = 'cancelled';
        if (msg && msg.proposal) msg.proposal.status = 'cancelled';
        return json({ ok: true, proposalId: prop.id, status: 'cancelled' });
      }
      let sched;
      if (prop.kind === 'brief') {
        const existing = state.agentsSchedules.find((s) => s.kind === 'brief' || s.id === 'brief');
        if (existing) {
          existing.rule = prop.rule;
          existing.timezone = prop.timezone;
          existing.enabled = true;
          existing.description = `${prop.rule} (${prop.timezone})`;
          sched = existing;
        } else {
          sched = {
            id: 'brief', kind: 'brief', title: 'Daily brief', prompt: '',
            rule: prop.rule, timezone: prop.timezone, enabled: true,
            description: `${prop.rule} (${prop.timezone})`,
            nextRunAt: Date.now() + 3600 * 1000, nextRun: `${prop.rule} (${prop.timezone})`,
            lastRunAt: null, lastResult: null, origin: 'agent', note: null,
          };
          state.agentsSchedules.unshift(sched);
        }
      } else {
        sched = {
          id: `sch_${hex().slice(0, 10)}`, kind: 'task',
          title: (prop.task || 'Scheduled task').slice(0, 80), prompt: prop.task || '',
          rule: prop.rule, timezone: prop.timezone, enabled: true,
          channel: prop.channel || undefined,
          description: `${prop.rule} (${prop.timezone})`,
          nextRunAt: Date.now() + 3600 * 1000, nextRun: `${prop.rule} (${prop.timezone})`,
          lastRunAt: null, lastResult: null, origin: 'agent', note: null,
        };
        state.agentsSchedules.unshift(sched);
      }
      prop.status = 'confirmed';
      if (msg && msg.proposal) {
        msg.proposal.status = 'confirmed';
        msg.proposal.scheduleId = sched.id;
      }
      return json({ ok: true, proposalId: prop.id, status: 'confirmed', schedule: sched });
    }
    if (p === '/api/agents/schedules' && req.method === 'GET') {
      if (!state.agentsSchedules) state.agentsSchedules = [];
      return json({ schedules: state.agentsSchedules });
    }
    if (p === '/api/agents/schedules' && req.method === 'POST') {
      if (!state.agentsSchedules) state.agentsSchedules = [];
      const kind = b.kind === 'brief' ? 'brief' : 'task';
      if (kind === 'brief' && state.agentsSchedules.some((s) => s.kind === 'brief' || s.id === 'brief')) {
        return json({ error: 'you already have a daily brief schedule; edit it instead', code: 'brief_exists' }, 409);
      }
      const rule = typeof b.rule === 'string' && b.rule.trim() ? b.rule.trim() : '0 8 * * 1-5';
      const timezone = typeof b.timezone === 'string' && b.timezone.trim() ? b.timezone.trim() : 'UTC';
      const sched = {
        id: kind === 'brief' ? 'brief' : `sch_${hex().slice(0, 10)}`,
        kind,
        title: typeof b.title === 'string' && b.title.trim() ? b.title.trim() : (kind === 'brief' ? 'Daily brief' : 'Scheduled task'),
        prompt: typeof b.prompt === 'string' ? b.prompt.trim() : '',
        rule,
        timezone,
        enabled: b.enabled !== false,
        description: `${rule} (${timezone})`,
        nextRunAt: Date.now() + 3600 * 1000,
        nextRun: `${rule} (${timezone})`,
        lastRunAt: null,
        lastResult: null,
        origin: 'api',
        note: null,
      };
      state.agentsSchedules.unshift(sched);
      return json({ created: true, schedule: sched }, 201);
    }
    if (p === '/api/channels' && req.method === 'GET') {
      if (!state.agentsChannels) {
        state.agentsChannels = [
          {
            id: 'ch_qa_ops', name: 'ops', createdAt: Date.now() - 86400000,
            projectId: 'chanproj_ch_qa_ops', memoryNamespace: 'chan:qa:ch_qa_ops',
            personaPrompt: 'Monitor synthetic health and storage backups.', workerLane: 'lane_ch_qa_ops',
          },
          {
            id: 'ch_qa_research', name: 'research', createdAt: Date.now() - 43200000,
            projectId: 'chanproj_ch_qa_research', memoryNamespace: 'chan:qa:ch_qa_research',
            personaPrompt: 'Summarise synthetic notes and open questions.', workerLane: 'lane_ch_qa_research',
          },
        ];
      }
      return json({ channels: state.agentsChannels });
    }
    if (p === '/api/channels' && req.method === 'POST') {
      if (!state.agentsChannels) state.agentsChannels = [];
      const raw = typeof b.name === 'string' ? b.name.trim().toLowerCase() : '';
      if (!raw || raw.length > 40 || !/^[a-z0-9_-]+$/.test(raw) || ['brief', 'tasks', 'all', 'everything'].includes(raw)) return json({ error: 'bad channel name', code: 'bad_channel_name' }, 400);
      if (typeof b.personaPrompt === 'string' && b.personaPrompt.trim().length > 4096) return json({ error: 'personaPrompt too long', code: 'bad_persona_prompt' }, 400);
      if (state.agentsChannels.some((c) => c.name === raw)) return json({ error: 'already exists', code: 'conflict' }, 409);
      const id = `ch_${hex().slice(0, 12)}`;
      const ch = {
        id, name: raw, createdAt: Date.now(),
        projectId: `chanproj_${id}`, memoryNamespace: `chan:qa:${id}`,
        personaPrompt: typeof b.personaPrompt === 'string' ? b.personaPrompt.trim() : '',
        workerLane: `lane_${id}`,
      };
      state.agentsChannels.push(ch);
      return json({ channel: ch }, 201);
    }
    if ((m = /^\/api\/channels\/([^/]+)$/.exec(p)) && req.method === 'PATCH') {
      const ch = (state.agentsChannels || []).find((c) => c.id === m[1]);
      if (!ch) return json({ error: 'not found' }, 404);
      if (typeof b.personaPrompt !== 'string' || b.personaPrompt.trim().length > 4096) return json({ error: 'bad personaPrompt', code: 'bad_persona_prompt' }, 400);
      ch.personaPrompt = b.personaPrompt.trim();
      return json({ channel: ch });
    }
    if ((m = /^\/api\/channels\/([^/]+)$/.exec(p)) && req.method === 'DELETE') {
      const before = (state.agentsChannels || []).length;
      state.agentsChannels = (state.agentsChannels || []).filter((c) => c.id !== m[1]);
      if (state.agentsChannels.length === before) return json({ error: 'not found' }, 404);
      return json({ deleted: true });
    }
    if (p === '/api/agents/runs' && req.method === 'GET') {
      state.agentsLog.list.push(Date.now());
      const st = url.searchParams.get('state') || '';
      const arch = url.searchParams.get('archived') || '0';
      const ch = (url.searchParams.get('channel') || '').trim().toLowerCase();
      if (st && !['queued', 'running', 'needs-input', 'done', 'failed', 'cancelled', 'interrupted'].includes(st)) return json({ error: 'bad state', code: 'bad_query' }, 400);
      if (!['0', '1', 'all'].includes(arch)) return json({ error: 'bad archived', code: 'bad_query' }, 400);
      const limit = Number(url.searchParams.get('limit') || 50);
      const runs = state.agentsRuns.filter((r) => (!st || r.state === st) && (!ch || r.channel === ch) && (arch === 'all' || (arch === '1') === !!r.archived)).sort((x, y) => y.createdAt - x.createdAt).slice(0, limit);
      return json({ runs: runs.map((r) => ({ ...r, elapsedMs: r.state === 'running' ? Date.now() - r.startedAt : r.elapsedMs })) });
    }
    const attMatch = p.match(/^\/api\/agents\/runs\/([^/]+)\/attachments$/);
    if (attMatch) {
      const rid = decodeURIComponent(attMatch[1]);
      const run = state.agentsRuns.find((r) => r.id === rid);
      if (!run) return json({ error: 'not found' }, 404);
      if (!state.qaTaskAttachments) state.qaTaskAttachments = new Map();
      if (!state.qaTaskAttachments.has(rid)) state.qaTaskAttachments.set(rid, []);
      const atts = state.qaTaskAttachments.get(rid);
      if (req.method === 'GET') return json({ attachments: atts }, 200);
      if (req.method === 'POST') {
        if (!['queued', 'running'].includes(run.state)) return json({ error: 'Attachments can only be added while a run is queued or running.', code: 'run_not_active' }, 409);
        const name = typeof b.name === 'string' ? b.name : '';
        if (!name || name.includes('..') || name.includes('/')) return json({ error: 'Invalid attachment filename.', code: 'bad_name' }, 400);
        if (atts.some((a) => a.name === name)) return json({ error: 'An attachment with that name already exists.', code: 'attachment_exists' }, 409);
        const bytes = typeof b.dataBase64 === 'string' ? Buffer.from(b.dataBase64, 'base64').length : 0;
        atts.push({ name, bytes });
        return json({ name, bytes, contentType: b.contentType || 'application/octet-stream' }, 201);
      }
    }
    if (p === '/api/agents/runs' && req.method === 'POST') {
      state.agentsCsrf = req.headers['x-csrf-token'] || null;
      if (b.routineId) return json({ error: 'Routines are not available yet.', code: 'routines_unavailable' }, 400);
      if (b.kind === 'task') {
        const prompt = typeof b.prompt === 'string' ? b.prompt.trim() : '';
        if (!prompt) return json({ error: 'Task prompt must be between 1 and 8192 characters.', code: 'bad_prompt' }, 400);
        if (b.harness && b.harness !== 'auto') return json({ error: 'Only the automatic local harness is supported for free-text tasks.', code: 'harness_unsupported' }, 400);
        if (b.approval === 'auto' && !state.agentsSettings.fullAuto) return json({ error: 'Full-auto approval is not enabled in your agent settings.', code: 'auto_not_enabled' }, 403);
        if (state.agentsSettings.paused) return json({ error: 'Agents are paused.', code: 'paused' }, 409);
        const id = hex();
        const title = prompt.split(/\r?\n/).map((l) => l.trim()).find(Boolean)?.slice(0, 80) || 'Task';
        if (!state.qaTaskAttachments) state.qaTaskAttachments = new Map();
        state.qaTaskAttachments.set(id, []);
        let runChannel = 'tasks';
        if (typeof b.channel === 'string' && b.channel.trim()) {
          const norm = b.channel.trim().toLowerCase();
          if (norm.length > 40 || !/^[a-z0-9_-]+$/.test(norm) || ['brief', 'tasks', 'all', 'everything'].includes(norm)) {
            return json({ error: 'Invalid channel name.', code: 'bad_channel' }, 400);
          }
          if (state.agentsChannels && !state.agentsChannels.some((c) => c.name === norm)) {
            return json({ error: 'Channel not found.', code: 'channel_not_found' }, 404);
          }
          runChannel = norm;
        }
        state.agentsRuns.unshift({
          id, title, channel: runChannel, state: 'queued', elapsedMs: 0, bucket: 'active', trigger: 'manual', kind: 'task',
          createdAt: Date.now(), archived: false, startedAt: 0,
          task: { prompt, harness: b.harness || 'auto', effort: b.effort || 'medium', approval: b.approval || 'ask', channel: runChannel },
        });
        return json({ runId: id }, 202);
      }
      if (b.kind !== 'brief') return json({ error: 'bad kind', code: 'bad_kind' }, 400);
      if (state.agentsSettings.paused) return json({ error: 'Agents are paused.', code: 'paused' }, 409);
      if (state.agentsFlags.busy || state.agentsRuns.some((r) => r.state === 'queued' || r.state === 'running')) return json({ error: 'Another agent run is in progress.', code: 'busy' }, 409);
      if (state.agentsFlags.cap) return json({ error: "The agents' token budget for today is used up.", code: 'cap' }, 409);
      const id = hex();
      const run = { id, title: 'Brief run', channel: 'brief', state: 'queued', elapsedMs: 0, bucket: 'active', trigger: 'manual', kind: 'brief', createdAt: Date.now(), archived: false, startedAt: 0 };
      state.agentsRuns.unshift(run);
      if (state.agentsFlags.noModel) {
        run.reason = 'no-model';
        state.agentsFeed.unshift({ id: hex(), kind: 'update', channel: 'brief', title: 'Brief delayed: no model loaded', createdAt: Date.now(), readAt: null, dismissedAt: null, runId: id, body: 'The brief waits until a chat model is loaded. Noevia does not load one for it.', links: [{ id, title: 'Brief run', state: 'queued' }] });
        return json({ runId: id }, 202);
      }
      const tick = (ms, fn) => setTimeout(() => { if (run.state !== 'cancelled') fn(); }, ms).unref();
      const go = () => {
      tick(1500, () => { run.state = 'running'; run.bucket = 'active'; run.startedAt = Date.now(); });
      tick(4500, () => {
        run.state = 'done'; run.bucket = 'finished'; run.elapsedMs = Date.now() - run.startedAt;
        state.agentsFeed.unshift({ id: hex(), kind: 'briefing', channel: 'brief', title: 'Daily brief', createdAt: Date.now(), readAt: null, dismissedAt: null, runId: id, points: ['1 agent run finished since the last brief.', 'Engine: chat-27b is loaded.'], links: [{ id, title: 'Daily brief', state: 'done' }], source: 'facts' });
      });
      };
      if (state.agentsFlags.holdBusy) { run.reason = 'busy'; run.hold = go; } else go();
      return json({ runId: id }, 202);
    }
    if ((m = /^\/api\/agents\/runs\/([^/]+)\/(cancel|archive)$/.exec(p)) && req.method === 'POST') {
      const run = state.agentsRuns.find((r) => r.id === m[1]);
      if (!run) return json({ error: 'not found' }, 404);
      if (m[2] === 'cancel') {
        if (run.bucket === 'finished') return json({ state: run.state });
        run.state = 'cancelled'; run.bucket = 'finished'; run.elapsedMs = run.startedAt ? Date.now() - run.startedAt : 0;
        return json({ state: 'cancelled' });
      }
      if (run.bucket !== 'finished') return json({ error: 'Run is still active.', code: 'active' }, 409);
      run.archived = b.archived === false ? false : true;
      return json({ ok: true, archived: run.archived });
    }
    if ((m = /^\/api\/agents\/runs\/([^/]+)\/outputs$/.exec(p)) && req.method === 'GET') {
      const run = state.agentsRuns.find((r) => r.id === m[1]);
      if (!run) return json({ error: 'not found' }, 404);
      const outputs = state.qaRunOutputs?.get(run.id) || (run.bucket === 'finished' || run.state === 'done' ? [{
        id: `${run.id}:report.md`,
        name: 'report.md',
        title: run.title || 'Synthetic run report',
        mimeType: 'text/markdown',
        bytes: 84,
        excerpt: 'Synthetic run summary: all checks green and zero pending errors.',
        createdAt: run.createdAt || Date.now(),
      }] : []);
      return json({ outputs });
    }
    if ((m = /^\/api\/agents\/runs\/([^/]+)\/outputs\/([^/]+)$/.exec(p)) && req.method === 'GET') {
      const run = state.agentsRuns.find((r) => r.id === m[1]);
      if (!run) return json({ error: 'not found' }, 404);
      const name = decodeURIComponent(m[2]);
      if (!['report.md', 'brief.md', 'summary.txt', 'data.json'].includes(name)) {
        return json({ error: 'Output filename is not allowed.', code: 'bad_output_name' }, 400);
      }
      const text = `# ${run.title || 'Synthetic run report'}\n\nSynthetic run summary: all checks green and zero pending errors.\n`;
      res.writeHead(200, {
        'Content-Type': 'text/markdown; charset=utf-8',
        'Content-Disposition': `attachment; filename="${name}"`,
        'X-Content-Type-Options': 'nosniff',
        'Content-Security-Policy': "default-src 'none'; sandbox",
        'Cache-Control': 'no-store',
      });
      return res.end(text);
    }
    if ((m = /^\/api\/agents\/runs\/([^/]+)\/steer$/.exec(p)) && req.method === 'POST') {
      const run = state.agentsRuns.find((r) => r.id === m[1]);
      if (!run) return json({ error: 'not found' }, 404);
      const text = typeof b.text === 'string' ? b.text.trim() : '';
      if (!text || text.length > 2048) return json({ error: 'bad text', code: 'bad_text' }, 400);
      if (run.kind === 'brief') return json({ steerable: false, reason: 'not_steerable' });
      if (!['queued', 'running'].includes(run.state)) return json({ steerable: false, reason: 'not_active' });
      if (run.pastCutoff) return json({ steerable: false, reason: 'past_steerable_point' });
      if (!state.qaRunSteers) state.qaRunSteers = new Map();
      const list = state.qaRunSteers.get(run.id) || [];
      const steer = { id: `st_${hex().slice(0, 8)}`, channel: run.channel || 'tasks', runId: run.id, instruction: text, createdAt: Date.now(), appliedAt: null };
      list.push(steer);
      state.qaRunSteers.set(run.id, list);
      return json({ steerable: true, steer });
    }
    if ((m = /^\/api\/agents\/runs\/([^/]+)$/.exec(p)) && req.method === 'GET') {
      const run = state.agentsRuns.find((r) => r.id === m[1]);
      if (!run) return json({ error: 'not found' }, 404);
      state.agentsLog.detail.push({ id: run.id, at: Date.now() });
      const steers = state.qaRunSteers?.get(run.id) || [];
      const attachments = state.qaTaskAttachments?.get(run.id) || [];
      const outputs = state.qaRunOutputs?.get(run.id) || (run.bucket === 'finished' || run.state === 'done' ? [{
        id: `${run.id}:report.md`,
        name: 'report.md',
        title: run.title || 'Synthetic run report',
        mimeType: 'text/markdown',
        bytes: 84,
        excerpt: 'Synthetic run summary: all checks green and zero pending errors.',
        createdAt: run.createdAt || Date.now(),
      }] : []);
      const steerable = run.kind !== 'brief' && ['queued', 'running'].includes(run.state) && !run.pastCutoff;
      if (run.qaFixture) {
        const closed = run.bucket === 'finished';
        const d6Tools = process.env.QA_D6_FIXTURES === '1' ? [
          { at: run.createdAt, tool: 'http.get', arg: '{"[1 hidden fields]":"[hidden]","url":"https://api.example.com/v1/items"}', ok: true },
          { at: run.createdAt + 1000, tool: 'Diary (hidden)', arg: 'Diary (hidden)', ok: true, diaryHidden: true },
        ] : [];
        return json({ ...run, endedAt: closed ? run.createdAt + run.elapsedMs : null, model: 'Synthetic model',
          tokensIn: 0, tokensOut: 0, toolCalls: d6Tools.length, errorCode: null, reason: null,
          steerable, steers, outputs, attachments,
          tools: d6Tools,
          steps: [
            { id: 'facts', label: 'Gather synthetic facts', state: 'done' },
            { id: 'approval', label: 'Review proposed note', state: run.state === 'needs-input' ? 'pending' : closed ? 'failed' : 'done' },
            { id: 'write', label: 'Prepare synthetic note', state: run.state === 'running' ? 'running' : 'pending' },
          ] });
      }
      const failed = run.state === 'failed';
      const steps = [['budgets', 'Check budgets'], ['wait', 'Wait for a free engine'], ['facts', 'Gather facts'], ['write', 'Write the brief'], ['post', 'Post to the feed']].map(([id, label], i) => ({ id, label, state: run.state === 'done' ? 'done' : failed ? (i < 1 ? 'done' : i === 1 ? 'failed' : 'pending') : i === 0 ? 'done' : i === 1 ? 'running' : 'pending' }));
      return json({ ...run, startedAt: run.startedAt || null, endedAt: null, model: 'chat-27b', tokensIn: 412, tokensOut: 96, toolCalls: 3, errorCode: failed ? 'no-model' : null, reason: run.state === 'queued' ? run.reason || null : null, steerable, steers, outputs, attachments, steps, tools: [{ at: run.createdAt, tool: 'runs.finished', arg: '1 runs', ok: true }] });
    }
    if (p === '/api/agents/settings' && (req.method === 'GET' || req.method === 'PUT')) {
      if (req.method === 'PUT') {
        const known = ['paused', 'dailyTokenCap', 'fullAuto', 'confirm'];
        if (Object.keys(b).some((k) => !known.includes(k))) return json({ error: 'bad body', code: 'bad_body' }, 400);
        if (b.fullAuto === true) return json({ error: 'Full auto is not available yet.', code: 'full_auto_unavailable' }, 400);
        state.agentsCsrf = req.headers['x-csrf-token'] || null;
        if (typeof b.paused === 'boolean') state.agentsSettings.paused = b.paused;
        if (typeof b.dailyTokenCap === 'number') state.agentsSettings.dailyTokenCap = b.dailyTokenCap;
      }
      return json(state.agentsSettings);
    }
    if (p === '/api/agents/stop' && req.method === 'POST') {
      state.agentsSettings.paused = true;
      let n = 0;
      for (const r of state.agentsRuns) { if (r.bucket !== 'finished') { r.state = 'cancelled'; r.bucket = 'finished'; n += 1; } }
      return json({ ok: true, paused: true, cancelled: n });
    }
    if (p === '/api/agents/audit' && req.method === 'GET') {
      // Synthetic records for the first run (slice 07 timeline): start, a model call that steps aside and then answers, the end. Newest first, like the server.
      const run = state.agentsRuns[0] ? state.agentsRuns[0].id : null;
      const t0 = Date.now() - 95000;
      const rows = [
        { id: 8, at: t0, runId: run, actor: 'user', action: 'run.start', target: null, outcome: 'ok', detailCode: 'brief' },
        { id: 9, at: t0 + 2000, runId: run, actor: 'agent', action: 'model.call', target: 'Synthetic-27B', outcome: 'started', detailCode: null },
        { id: 10, at: t0 + 30000, runId: run, actor: 'agent', action: 'model.call', target: 'Synthetic-27B', outcome: 'yielded', detailCode: null },
        { id: 11, at: t0 + 61000, runId: run, actor: 'agent', action: 'model.call', target: 'Synthetic-27B', outcome: 'ok', detailCode: null },
        { id: 12, at: t0 + 90000, runId: run, actor: 'agent', action: 'run.end', target: null, outcome: 'done', detailCode: null },
      ];
      return json({ entries: rows.reverse() });
    }
    // Approvals and everything else do not exist in S1: 404 like any unknown path.
    return json({ error: 'not found' }, 404);
  }
  return json({ error: `stub: ${p}` }, 404);
}).on('upgrade', novieScreen.upgrade).listen(PORT, '127.0.0.1', () => console.log(`v2 stub on http://127.0.0.1:${PORT}/ui-v2.html (dist ${DIST})`));

// The stub never outlives what started it. A script that is killed (a timeout, a SIGKILL, the runner stopped) cannot close its stub, and a stub left
// on the build host holds a port and CPU for the next run (it made chat_turn_nodeoff fail on the build host). So: a stop signal ends it, and so does the start
// script going away (its parent process changes, which is what an orphan looks like on Linux and macOS). QA_STUB_KEEP=1 turns the parent check off,
// for a stub started by hand in a terminal that is then closed.
for (const sig of ['SIGTERM', 'SIGINT', 'SIGHUP']) process.on(sig, () => process.exit(0));
if (process.env.QA_STUB_KEEP !== '1') {
  const parent = process.ppid;
  // A process that has ended but not yet been reaped (a killed runner under a supervisor that is slow to wait for it) still answers kill(pid, 0): count it as gone.
  const gone = (pid) => {
    try { process.kill(pid, 0); } catch (e) { return e.code === 'ESRCH'; }
    try { return /^\d+ \(.*\) Z/.test(require('node:fs').readFileSync(`/proc/${pid}/stat`, 'utf8')); } catch { return false; }
  };
  const runner = Number(process.env.QA_RUNNER_PID) || 0;
  // Under the runner, a stub whose start script is already gone (its parent is init) has nothing to wait for. Outside the runner a parent of 1 is a
  // legitimate launch (`docker run --init`), so only the runner's own pid is trusted there.
  if (runner && parent === 1) process.exit(0);
  setInterval(() => { if (process.ppid !== parent || (runner && gone(runner))) process.exit(0); }, 500).unref();
}
