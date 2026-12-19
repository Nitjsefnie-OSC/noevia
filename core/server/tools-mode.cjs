'use strict';
// How a project or free chat picks its tools (Automatic or Manual), and what Automatic does when the
// routed model cannot take tools. Pure: the caller supplies the project record and the template check.
//
// toolsModeOf mirrors the web (noevia-web src/tools-mode.ts): an explicit toolsMode wins; without one,
// a project that holds its own toolbox list is Manual, and one without a list is Automatic. Records
// stored before toolsMode existed keep the meaning they had (a list means Manual), so reading an old
// project never changes its tool set.

/** 'auto' (Automatic: the default set, plus what a message needs (#1550), narrowed per message) or
 *  'manual' (the project's own list). */
function toolsModeOf(project) {
  if (project && (project.toolsMode === 'auto' || project.toolsMode === 'manual')) return project.toolsMode;
  return project && Array.isArray(project.toolboxes) ? 'manual' : 'auto';
}

/** The mode a new project starts in (#1522). Automatic, unless the request chose Manual: an explicit
 *  toolsMode, or its own toolbox list (an API caller that sends a list has picked its tools by hand,
 *  and Automatic would silently ignore that list). The web sends neither, so it gets Automatic. */
function initialToolsMode(body) {
  if (body && (body.toolsMode === 'auto' || body.toolsMode === 'manual')) return body.toolsMode;
  return body && Array.isArray(body.toolboxes) ? 'manual' : 'auto';
}

/**
 * #1550: whether the tool gate's verdict (tool-gate.cjs evaluate) says this turn needs a tool. A rule or
 * the decision service picking a tool is `decision` = { tool, mode }. Everything else is not a verdict
 * that a tool is needed: 'none' (chit-chat, low confidence, a timeout, an error, the gate off, or no gate
 * at all). An unavailable gate therefore keeps the routed model.
 */
function gateSaysToolNeeded(gate) {
  return !!gate && !!gate.decision && gate.decision !== 'none';
}

// Roles tried, in order, when the routed role's model cannot take tools (#1550): Smart first, the
// model meant for tool work; then Code, then Fast. The routed role itself is never retried.
const FALLBACK_ROLES = ['smart', 'code', 'fast'];

/**
 * #1550: Automatic tools on a routed model whose chat template cannot take tools would be answered
 * without them. Keep the model when it can take tools (or when its template is unknown, which the
 * template gate allows); otherwise move the turn to the first tool-capable role model.
 *
 * @param {{ model: string, routedRole: string|null, roles: Record<string, string|null|undefined>,
 *           allowsTools: (model: string, role: string|null) => Promise<boolean>,
 *           hostOf?: (role: string|null) => string }} input  #1854: `hostOf` names where a role runs ('local' or
 *   `machine:<id>`); omitted, every role is here, as before.
 * @returns {Promise<{ rerouted: boolean, model: string, role: string|null }>} `rerouted: false` keeps
 *   the routed model; the caller's template gate then sends the "answers without tools" notice.
 */
async function toolCapableRoute({ model, routedRole, roles = {}, allowsTools, hostOf = () => '' }) {
  if (await allowsTools(model, routedRole)) return { rerouted: false, model, role: routedRole };
  for (const role of FALLBACK_ROLES) {
    const candidate = roles[role];
    // #1854: the same name on another machine is another server (its own template and verdict), so it is a candidate.
    if (!candidate || role === routedRole || (candidate === model && hostOf(role) === hostOf(routedRole))) continue;
    if (await allowsTools(candidate, role)) return { rerouted: true, model: candidate, role };
  }
  return { rerouted: false, model, role: routedRole };
}

// ── #1550: what Automatic adds for one message ─────────────────────────────
//
// Automatic's own list is the operator default (core) plus the account's connected connectors
// (toolboxes-permitted.cjs). Tool routing and the tool gate only narrow or pick from that list, so
// without this step an Automatic chat could never search the web or reach Nextcloud: the model said
// it could not browse, and the #1520/#1521 notes pointed at a "+ > Tools" list Automatic does not show.
//
// Here a message that plainly needs a box adds it for that turn, from the boxes this server offers
// to this account. Deterministic (no model, no embedding), so it works when the search model is
// down and never adds tools to chit-chat. Bounded:
//   - only boxes with at least one read tool (a box of writes only, such as sending mail or calendar
//     administration, stays a hand-picked Manual choice), at most MAX_ADDED per turn;
//   - a box holding the user's data (anything but PUBLIC_BOXES) only when the answering model is local
//     (the #815 rule): a cloud provider or cloud route never gets the user's Nextcloud through Automatic;
//   - Web search is not added beside a Nextcloud box unless the message asks for the web explicitly, so
//     private note text is not sent to a search service on a guess; a URL only in a short one-line
//     message (tool-gate prefetchableSearch), so a pasted email with a link is not fetched;
//   - every write still stops at the approval card, and one reachable only through an added box asks per
//     call even under "Allow for this chat" (chat.cjs).

const URL_RE = /\bhttps?:\/\/[^\s<>"')\]]+/i;
// Explicit requests to use the web. These alone add Web search beside a Nextcloud box.
const EXPLICIT_WEB_RE = /\b(?:search(?:\s+(?:the|on\s+the))?\s+(?:web|internet|online)|web\s*search|(?:on|from)\s+the\s+(?:web|internet)|(?:search|look(?:\s+it)?\s*up|find\s+it)\s+online|google(?!\s+(?:drive|docs?|sheets?|slides|calendar|photos|keep|mail))\s+(?:it|this|that|for)\b|browse\s+(?:the\s+)?(?:web|internet))\b/i;
// A question about the current state of the world. Qualified on purpose: a bare "current", "recent",
// "online" or "today's" fires on questions that need no web ("the current through a resistor", "a poem
// about today's sunset").
const WEB_RE = new RegExp([
  String.raw`\b(?:latest|newest)\b`,
  String.raw`\b(?:most\s+)?recent(?:ly)?\s+(?:news|releases?|versions?|updates?|events|changes)\b`,
  String.raw`\bcurrent(?:ly)?\s+(?:stable\s+)?(?:versions?|releases?|prices?|rates?|exchange\s+rates?|news|events|weather|status|president|prime\s+minister|ceo|champions?|lts)\b`,
  String.raw`\b(?:today|tonight|this\s+(?:week|month|year))'?s\s+(?:top\s+)?(?:news|headlines|weather|forecast|prices?|rates?|exchange\s+rates?|scores?|results|releases?)\b`,
  String.raw`\b(?:news|headlines|weather|forecast|exchange\s+rates?|stock\s+prices?|price\s+of)\b`,
  String.raw`\b(?:cite\s+(?:your\s+|the\s+)?sources?|with\s+sources?|source\s+urls?)\b`,
  String.raw`\blook\s*up\b`,
].join('|'), 'i');
const NEXTCLOUD_RE = /\bnext\s?cloud\b/i;
// "my calendar", "our shared notes", "my Nextcloud tasks": a possessive or the Nextcloud name points
// the app word at the user's own data rather than at the topic in general.
const NEXTCLOUD_APPS = [
  { box: 'nextcloud-notes', words: 'notes?' },
  { box: 'nextcloud-calendar', words: 'calendars?|appointments?|meetings?|events?|agenda|schedule' },
  { box: 'nextcloud-tasks', words: 'tasks?|to-?dos?|reminders?' },
  { box: 'nextcloud-contacts', words: 'contacts?|address\\s*books?' },
  { box: 'nextcloud-mail', words: 'e-?mails?|mail|inbox' },
];
const FILES_WORDS = 'files?|folders?|director(?:y|ies)|documents?|docs';
const WIKIPEDIA_RE = /\bwikipedia\b/i;
// L38 F8 (T2 M3): the Diary patterns are the Rust front's, character for character (tools_mode.rs `DIARY`, `DIARY_MINE`;
// tools-mode-web-choice.test.cjs reads that file and fails on any difference), so a message names the Diary on a Node
// turn exactly as it does on a Rust one. The older bare "dairy" and the loose "yesterday i" alone are gone.
const DIARY_RE = new RegExp(String.raw`\b(?:in\s+my\s+diary|my\s+(?:diary|dairy|journal)|diary|journal|yesterday\s+i|last\s+(?:week|month)\s+i|(?:did\s+i\s+write|what\s+i\s+wrote)\s+(?:yesterday|today|this\s+morning|last\s+(?:night|week|month)|most\s+recently|recently|on\s+\w+day)|(?:what|which|where|when)\s+(?:(?:day|week|month|date|time|year|entry|entries)\s+)?(?:did|have|had)\s+i\s+(?:ever\s+)?(?:write|wrote|written|note|noted|jot|jotted|journal|journaled|journalled|record|recorded)\s+(?:down\s+)?(?:about|on|regarding|concerning|last|this|during|around|since|over|today|yesterday|recently|lately|earlier|in\s+(?:(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*|20\d\d))|did\s+i\s+(?:ever\s+)?(?:write|note|jot\s+down|journal|record)\s+(?:anything\s+|something\s+)?(?:about|on)|my\s+(?:diary\s+|journal\s+)?entries)\b`, 'i');
// The part of DIARY that says the Diary is the person's own: a request for new writing keeps the Diary only with it.
const DIARY_MINE_RE = new RegExp(String.raw`\b(?:in\s+my\s+diary|my\s+(?:diary|dairy|journal)|yesterday\s+i|last\s+(?:week|month)\s+i|my\s+(?:diary\s+|journal\s+)?entries)\b`, 'i');
// What a message asks for where one keyword is not enough (rs/crates/tool-gate/src/intent.rs `creative_request`,
// kept equal by the same test): a writing verb followed within a few words by the kind of piece.
const CREATIVE_VERBS = ['write', 'compose', 'draft', 'create', 'generate', 'invent', 'craft', 'pen', 'tell', 'make'];
const CREATIVE_PIECES = new Set(('story stories tale tales fable novel novella chapter fiction poem poems poetry haiku haikus limerick '
  + 'sonnet verse ballad song songs lyrics rap script screenplay scene monologue dialogue joke jokes riddle essay essays article blog '
  + 'speech note letter paragraph post blurb').split(' '));
const CREATIVE_WINDOW = 6;
function creativeWords(message) {
  const out = []; let cur = '';
  for (let i = 0; i < message.length; i++) {
    const c = message.charCodeAt(i);
    if ((c >= 48 && c <= 57) || (c >= 65 && c <= 90) || (c >= 97 && c <= 122)) cur += String.fromCharCode(c).toLowerCase();
    else if (cur) { out.push(cur); cur = ''; }
  }
  if (cur) out.push(cur);
  return out;
}
/** The message asks for a new piece of writing ("write a story about ... (Diary)"), not a question about writing. */
function creativeRequest(message) {
  const w = creativeWords(typeof message === 'string' ? message : '');
  return w.some((word, i) => {
    if (!CREATIVE_VERBS.includes(word)) return false;
    const before = (k) => (i - k >= 0 ? w[i - k] : undefined);
    if (['i', 'we', 'did'].includes(before(1)) || before(2) === 'did') return false;
    let from = i + 1;
    if (word === 'tell' || word === 'make') {
      if (['me', 'us', 'up'].includes(w[from])) from++;
      if (!['a', 'an', 'some', 'another'].includes(w[from])) return false;
    }
    return w.slice(from, from + CREATIVE_WINDOW).some((next) => CREATIVE_PIECES.has(next));
  });
}
const MAX_ADDED = 3;
// Boxes that hold no user data: Automatic may add them whichever provider answers.
const PUBLIC_BOXES = new Set(['web-search', 'offline-wikipedia']);
// #1646: boxes whose results hold no user data, so a hybrid cloud route may offer them. An allow-list:
// every other box (storage, Nextcloud, Drive, Project documents, the Diary, any connector or MCP box
// this server learns about later) counts as private-data and fails closed. `core` is the clock and
// the project-file reader; the reader is private-data and is taken out of it (PRIVATE_CORE_TOOLS).
const CLOUD_SAFE_BOXES = new Set(['core', 'web-search', 'web-crawl', 'offline-wikipedia']);
const PRIVATE_CORE_TOOLS = new Set(['read_project_file']);
// #1592 review: boxes whose results the health pre-rule may skip on a cloud route: search results and
// offline Wikipedia are public reference text. web-crawl is NOT here: a fetched page can be the user's
// own document behind a share link, so its results keep the health rule (#1647: when in doubt, stay local).
const HEALTH_PUBLIC_BOXES = new Set(['web-search', 'offline-wikipedia']);
/** #1592/#1700: positively public: offered by a search or Wikipedia box (HEALTH_PUBLIC_BOXES), and not the project
 *  reader or a tool of any private-data box. An unknown name, or a non-string, is not public. */
function isPublicToolName(name, boxes) {
  if (typeof name !== 'string' || !name || PRIVATE_CORE_TOOLS.has(name)) return false;
  const list = Array.isArray(boxes) ? boxes : [];
  const offers = (b) => !!b && (b.tools || []).some((t) => t?.function?.name === name);
  return !list.some((b) => b && isPrivateDataBox(b.id) && offers(b)) && list.some((b) => b && HEALTH_PUBLIC_BOXES.has(b.id) && offers(b));
}
/** Whether a toolbox may be offered to a hybrid cloud route that has no per-chat allowCloud grant. */
function isPrivateDataBox(id) { return !CLOUD_SAFE_BOXES.has(id); }

// L38 F8: the toolboxes that read the owner's own personal data: the Diary, the storage files box, Google Drive and
// every Nextcloud box. Narrower than "private" (isPrivateDataBox: anything not cloud-safe). The Rust front has the
// same set (rs/crates/chat-egress `PERSONAL_BOXES` and `is_personal_box`); tools-mode-personal.test.cjs checks the
// two lists are equal, so changing one without the other fails CI.
// The boxes known to read none of the person's own data. Every other id is personal (deny by default), so a box
// added later stays out of everyday chats until it is listed here on purpose. The Rust front's
// `chat_egress::NON_PERSONAL_BOXES` is the same list; tools-mode-personal.test.cjs fails if they differ.
const NON_PERSONAL_BOXES = new Set(['core', 'project-docs', 'web-search', 'web-crawl', 'offline-wikipedia']);
function isPersonalBox(id) { return typeof id === 'string' && !NON_PERSONAL_BOXES.has(id); }

// L38 F8: the turn's web choice, as the Rust front's `web_need::web_choice` (a shared table,
// rs/crates/chat-prepare/tests/fixtures/web-choice.v1.json, is checked on both sides): `webMode` first, then an older
// client's Web chip ON (its OFF is not a choice), then the person's saved opt-out, else the automatic decision.
const WEB_EGRESS_BOXES = ['web-search', 'web-crawl'];
function webChoice({ webMode, webChip, userOff } = {}) {
  if (webMode === 'on') return 'on';
  if (webMode === 'off') return 'off';
  if (webMode === 'auto') return userOff === true ? 'off' : 'auto';
  if (webChip === true) return 'on';
  if (userOff === true) return 'off';
  return 'auto';
}
/** The web choice on a turn the front relays to Node, as `web_need::relayed_choice`: `webChoice`, except that an older
 *  client's `webChip: false` with no recognised `webMode` is still Off, and a pick of the web box (`pickedWeb`) is On when
 *  nothing else chose (the saved opt-out beats a pick). A turn with no chip at all is Auto here: the front still marks it. */
function relayedWebChoice({ webMode, webChip, userOff, pickedWeb } = {}) {
  const c = webChoice({ webMode, webChip, userOff });
  if (c !== 'auto') return c;
  if (webMode !== 'auto' && webChip === false) return 'off';
  return pickedWeb === true ? 'on' : 'auto';
}
/** Whether the saved opt-out lets web box `id` be offered: only a turn's own On beats it, and only for Web search
 *  (as `web_need::web_box_allowed` and the offer's rule). */
function webBoxAllowed(choice, id, savedOff = []) {
  return (id === 'web-search' && choice === 'on') || !savedOff.includes(id);
}
/** Whether the web is open on a turn Node serves. Node has no web decision call: an automatic turn is open only where
 *  the rules alone call for the web (automaticBoxesFor names web-search), never in the Diary. A follow-up the rules do
 *  not open inherits the web from the recent history, newest first, over the last CARRY_USER_TURNS user messages: a
 *  user message the rules open opens it, one about the person's own data stops the carry, and so does a Diary tool
 *  result or any tool result that is not positively public; a result of a Web search tool opens it. `earlier` is
 *  oldest first: a string is a user message, `{ tool: name }` a tool result; `toolKind(name)` is 'web', 'public' or
 *  'private'. A current message about the person's own data inherits nothing. As `web_need::node_open`. */
function webOpenOnNode(choice, message, earlier = [], diary = false, toolKind = () => 'private') {
  if (choice === 'on') return true;
  if (choice === 'off') return false;
  if (diary) return false;
  const verdict = (m) => {
    const ids = automaticBoxesFor(m);
    if (ids.includes('web-search')) return 'yes';
    return ids.some((id) => id.startsWith('nextcloud-') || id === 'diary') ? 'personal' : 'no';
  };
  const own = verdict(message);
  if (own !== 'no') return own === 'yes';
  // The whole window is read (as carriedPublicBoxes does): the web was in use in it, and nothing in it is the person's
  // own data, a Diary tool result, or any tool result that is not positively public (an unnamed one included).
  const list = Array.isArray(earlier) ? earlier : [];
  let users = 0;
  let sawWeb = false;
  let stop = false;
  for (let i = list.length - 1; i >= 0 && users < CARRY_USER_TURNS; i--) {
    const e = list[i];
    if (typeof e === 'string') {
      users++;
      const v = verdict(e);
      if (v === 'yes') sawWeb = true;
      else if (v === 'personal') stop = true;
    } else if (e && typeof e.tool === 'string') {
      if (require('./diary-scope.cjs').isDiaryTool(e.tool)) { stop = true; continue; }
      const kind = toolKind(e.tool);
      if (kind === 'web') sawWeb = true;
      else if (kind !== 'public') stop = true;
    }
  }
  return sawWeb && !stop;
}
/** An `@` mention of a box id, or of one of its tools (`toolNames`), in the message (the one exception a closed web keeps). */
function mentionsBox(message, id, toolNames = []) {
  if (typeof message !== 'string') return false;
  for (const m of message.matchAll(/(?:^|\s)@([A-Za-z0-9_.-]+)/g)) if (m[1] === id || toolNames.includes(m[1])) return true;
  return false;
}

/**
 * L38 F8: whether box `id` may be offered, as the Rust front's `ToolPolicy::allows`. With `gate` off (the default)
 * everything is allowed, which is the behaviour before this. With it on: a box the person turned off (`off`, never
 * `core`) is never offered, and a personal box is offered only in the Diary (`diaryContext`), when the person picked
 * it for this turn or project (`explicit`), or when it is in their saved opt-in (`personalOn`).
 * Privacy invariant: outside the Diary, wording never brings a personal box in.
 *
 * @param {string} id
 * @param {{ gate?: boolean, diaryContext?: boolean, personalOn?: string[], off?: string[], explicit?: boolean }} policy
 */
function boxAllowed(id, policy = {}) {
  if (!policy || !policy.gate) return true;
  if (id !== 'core' && Array.isArray(policy.off) && policy.off.includes(id)) return false;
  return !isPersonalBox(id) || policy.explicit === true || policy.diaryContext === true
    || (Array.isArray(policy.personalOn) && policy.personalOn.includes(id));
}

const possessive = (words) => new RegExp(`\\b(?:my|our)\\s+(?:[\\w-]+\\s+){0,2}(?:${words})\\b`, 'i');
const bare = (words) => new RegExp(`\\b(?:${words})\\b`, 'i');

/** Whether a message asks for current information from the web (a short one-line message with a URL counts). */
function wantsWeb(message) {
  const text = typeof message === 'string' ? message.slice(0, 4000) : '';
  if (!text.trim()) return false;
  // A link inside pasted text (an email, a long multi-line message) is never fetched on a word like
  // "latest" alone: the gate prefetches a URL first and without a length limit, so only an explicit
  // request to use the web adds Web search there (#1550 review).
  const hasUrl = URL_RE.test(text), shortSearch = require('./tool-gate.cjs').prefetchableSearch(text);
  if (hasUrl && !shortSearch) return EXPLICIT_WEB_RE.test(text);
  if (EXPLICIT_WEB_RE.test(text) || WEB_RE.test(text)) return true;
  return hasUrl && shortSearch;
}

/** The box ids a message plainly needs, most specific first. Pure; the caller checks availability. */
function automaticBoxesFor(message) {
  const text = typeof message === 'string' ? message.slice(0, 4000) : '';
  if (!text.trim()) return [];
  const out = [];
  const named = NEXTCLOUD_RE.test(text);
  let app = false;
  for (const { box, words } of NEXTCLOUD_APPS) {
    if ((named && bare(words).test(text)) || possessive(words).test(text)) { out.push(box); app = true; }
  }
  // Nextcloud named with no app means its files ("list my Nextcloud top folders"); "my files" too.
  if ((named && (!app || bare(FILES_WORDS).test(text))) || possessive(FILES_WORDS).test(text)) out.push('nextcloud-files');
  if (DIARY_RE.test(text) && (DIARY_MINE_RE.test(text) || !creativeRequest(text))) out.push('diary');
  if (WIKIPEDIA_RE.test(text)) out.push('offline-wikipedia');
  // Beside the user's own Nextcloud or Diary data, the web only when asked for by name: "the latest in my diary"
  // must not send note text to a search service.
  const private_ = out.some((id) => id.startsWith('nextcloud-') || id === 'diary');
  if (private_ ? EXPLICIT_WEB_RE.test(text) : wantsWeb(text)) out.push('web-search');
  return out;
}

/** Whether one box may be added: not a connector, at least one read tool, local-only if it holds user data,
 *  and ready for this account. `ready` throwing counts as not ready. */
function automaticEligible(box, { connectorBoxes, isWriteTool, ready, privateData }) {
  if (!box || typeof box.id !== 'string' || connectorBoxes.has(box.id)) return false;
  if (!privateData && !PUBLIC_BOXES.has(box.id)) return false;
  const names = (box.tools || []).map((t) => t && t.function && t.function.name).filter((n) => typeof n === 'string');
  if (!names.some((n) => !isWriteTool(n))) return false;
  try { return ready(box) === true; } catch { return false; }
}

/**
 * #1550: the boxes this Automatic turn adds to its own list. The message is matched first; only the boxes it
 * names are looked up and checked, so `ready` (the account's storage read) runs only for those.
 *
 * @param {{ message: string, base?: string[], boxes: object[], connectorBoxes: Set<string>,
 *           isWriteTool: (name: string) => boolean, ready?: (box: object) => boolean,
 *           privateData?: boolean, max?: number }} input
 *   `boxes` is allToolboxes() (offered and discovered); `privateData` is true only when the answering
 *   model is local (no external provider, no cloud route, the default provider).
 * @returns {string[]}
 */
function automaticAdditions({ message, base = [], boxes, connectorBoxes, isWriteTool, ready = () => true, privateData = false, max = MAX_ADDED, carried = [], allow = () => true }) {
  const have = new Set(base);
  const byId = new Map((Array.isArray(boxes) ? boxes : []).filter((b) => b && typeof b.id === 'string').map((b) => [b.id, b]));
  const out = [];
  const own = automaticBoxesFor(message);
  // #1692: public boxes the chat already used keep going on a follow-up, after the message's own boxes. Never
  // beside a Nextcloud box the message itself asks for (the same rule as automaticBoxesFor: no private text to
  // a search service on a guess).
  // #1702: nor when the turn already carries a Nextcloud box (a project or connector selection).
  const privateTurn = own.some((id) => id.startsWith('nextcloud-') || id === 'diary') || base.some((id) => typeof id === 'string' && (id.startsWith('nextcloud-') || id === 'diary'));
  const keep = (Array.isArray(carried) ? carried : []).filter((id) => id === 'diary' || (!privateTurn && PUBLIC_BOXES.has(id)));
  for (const id of [...own, ...keep]) {
    if (out.length >= max) break;
    if (have.has(id) || out.includes(id) || !byId.has(id)) continue;
    if (!allow(id)) continue; // L38 F8: a personal box the person has not switched on, or a box they turned off
    if (automaticEligible(byId.get(id), { connectorBoxes, isWriteTool, ready, privateData })) out.push(id);
  }
  return out;
}

// #1692: how far back a follow-up looks for the public boxes the chat was using.
const CARRY_USER_TURNS = 3;
/**
 * #1692: the public boxes (PUBLIC_BOXES) an Automatic chat was using in its recent turns, so a follow-up such as
 * "using what your search found, how many days ago was that?" keeps Web search on the same route. Read from the
 * last CARRY_USER_TURNS user messages (what automaticBoxesFor would have added for them) and from tool results the
 * client sent back (`{ role: 'tool', name }`, matched to the box that offers that tool). Only public boxes are
 * carried: a box with the user's own data still needs this message to ask for it.
 *
 * @param {{ history: Array<{ role: string, content?: string, name?: string }>, boxes: object[] }} input
 * @returns {string[]}
 */
function carriedPublicBoxes({ history, boxes }) {
  const list = Array.isArray(history) ? history : [];
  const out = [];
  const add = (id) => { if (PUBLIC_BOXES.has(id) && !out.includes(id)) out.push(id); };
  let users = 0;
  let diaryUsed = false;
  let stopPublic = false;
  for (let i = list.length - 1; i >= 0 && users < CARRY_USER_TURNS; i--) {
    const h = list[i];
    if (!h || typeof h !== 'object') continue;
    if (h.role === 'user' && typeof h.content === 'string') {
      users++;
      const ids = automaticBoxesFor(h.content);
      // #1702: a recent turn about the user's own Nextcloud or Diary data: nothing public is carried (no note text to a search).
      if (ids.some((id) => id.startsWith('nextcloud-') || id === 'diary')) {
        stopPublic = true;
        continue;
      }
      if (!stopPublic) for (const id of ids) add(id);
    } else if (h.role === 'tool' || h.role === 'function') {
      if (typeof h.name === 'string' && require('./diary-scope.cjs').isDiaryTool(h.name)) {
        diaryUsed = true;
        stopPublic = true;
        continue;
      }
      // #1702: a recent private tool result (any tool that is not positively public, writes included): no public carry.
      if (!isPublicToolName(h.name, boxes)) return diaryUsed ? ['diary'] : [];
      if (!stopPublic) {
        for (const b of Array.isArray(boxes) ? boxes : []) {
          if (b && (b.tools || []).some((t) => t?.function?.name === h.name)) add(b.id);
        }
      }
    }
  }
  if (diaryUsed) return ['diary'];
  return stopPublic ? [] : out;
}

/**
 * The order a turn's boxes are resolved in (resolveTools spends the tool cap and token budget in this order):
 * the default boxes and the Project documents box first (`head`), then the boxes Automatic added, then the
 * rest. So an added box can never push out the core tools.
 */
function orderWithAdditions(ids, added, head) {
  const isHead = (id) => head.includes(id) && !added.includes(id);
  return [...ids.filter(isHead), ...added.filter((id) => ids.includes(id)), ...ids.filter((id) => !isHead(id) && !added.includes(id))];
}

/** A storage connection whose app password the Nextcloud MCP server can be handed (mcp-wiring mcpAuthHeaders). */
function nextcloudStorageConnected(storage) {
  return !!storage && ['nextcloud', 'webdav'].includes(storage.kind) && !!storage.username && !!storage.secret;
}

/**
 * #1550: per request, whether Automatic may add a box for `user`. A box on the `nextcloud` MCP server needs the
 * account's own Nextcloud connection with an allowed origin, the same test the tool call makes before forwarding
 * the credential; without it the turn gets the "connect Nextcloud" note instead of a tool that can only fail.
 * Other boxes are ready once this server offers them (the sign-in and Diary add-on filters run later). The
 * storage is read at most once per checker, and only when a Nextcloud box is asked about. Fails closed.
 *
 * @param {{ getStorage: (userId: string) => object, originAllowed: (url: string) => boolean }} deps
 * @returns {(user: { id: string }|null) => (box: { server?: string }) => boolean}
 */
function createAutomaticToolsReady({ getStorage, originAllowed }) {
  return function automaticToolsReady(user) {
    let nextcloud;
    const nextcloudReady = () => {
      if (nextcloud !== undefined) return nextcloud;
      nextcloud = false;
      if (!user || typeof user.id !== 'string') return nextcloud;
      try {
        const storage = getStorage(user.id);
        nextcloud = nextcloudStorageConnected(storage) && originAllowed(storage.baseUrl) === true;
      } catch { nextcloud = false; }
      return nextcloud;
    };
    return (box) => !box || box.server !== 'nextcloud' || nextcloudReady();
  };
}

module.exports = { toolsModeOf, initialToolsMode, gateSaysToolNeeded, toolCapableRoute, FALLBACK_ROLES,
  automaticBoxesFor, automaticEligible, automaticAdditions, carriedPublicBoxes, CARRY_USER_TURNS, orderWithAdditions, wantsWeb, MAX_ADDED, PUBLIC_BOXES,
  CLOUD_SAFE_BOXES, PRIVATE_CORE_TOOLS, HEALTH_PUBLIC_BOXES, isPrivateDataBox, isPublicToolName,
  NON_PERSONAL_BOXES, isPersonalBox, boxAllowed, WEB_EGRESS_BOXES, webChoice, relayedWebChoice, webBoxAllowed, webOpenOnNode, mentionsBox,
  DIARY_RE, DIARY_MINE_RE, creativeRequest, CREATIVE_VERBS, CREATIVE_PIECES, CREATIVE_WINDOW,
  nextcloudStorageConnected, createAutomaticToolsReady };
