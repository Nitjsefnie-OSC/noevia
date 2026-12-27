'use strict';
// ── Toolboxes and built-in tools ──────────────────────────────────────────
// Everything about WHICH tools a chat is offered and how the built-in ones
// run: the core box, the per-model count cap and token budget, the resolver,
// the read/write classification that gates approvals, and the executor for
// noevia's own tools. MCP boxes arrive through the injected `mcpBoxes`; the
// MCP executor is injected too, so this module never touches the network.
//
// Pure parts (estimateToolTokens, toolCapFor, the constants) are exported at
// module level. Everything that needs live state comes from createToolboxes,
// so tests can hand it a fake discovery result and a fake prefill store
// without booting the server.

// ── Built-in tools (Pi-style JSON-Schema schema, master step 13) ──────────
// Two safe built-ins to start. The schema follows the OpenAI-compatible
// function-calling format every provider speaks (and pi-ai uses TypeBox to
// produce exactly this shape). Results return to the model as role:'tool'
// messages keyed by tool_call_id — the wire form of pi's toolResult.
const CORE_TOOLS = [
  {
    type: 'function',
    function: {
      name: 'get_current_time',
      description:
        'Get the current date and time on the server, optionally in a specific IANA timezone (e.g. Europe/Berlin). Use whenever freshness, "today", or a timezone matters.',
      parameters: {
        type: 'object',
        properties: { timezone: { type: 'string', description: 'Optional IANA timezone name' } },
        required: [],
      },
    },
  },
  {
    type: 'function',
    function: {
      name: 'read_project_file',
      description:
        'Read an attached source or enabled instruction skill by its name as listed. Skills support offset pagination. For PDFs use startPage/endPage (up to 5 pages) and offset to read beyond summaries; results include page and version references.',
      parameters: {
        type: 'object',
        properties: { name: { type: 'string', description: 'File name as listed (e.g. Folder/Text/notes.md), or just notes.md if unique' }, startPage: { type: 'integer', minimum: 1 }, endPage: { type: 'integer', minimum: 1 }, offset: { type: 'integer', minimum: 0 } },
        required: ['name'],
      },
    },
  },
];

const DELEGATED_FAILURE = /^ERROR(?: from tool)?: /;
const TOOL_RESULT_CAP = 8000; // chars — protect the context window

// A tool definition is re-sent on EVERY turn, so its size is a recurring cost.
//
// Estimating it as chars/4 is wrong twice over. The provider does not put the
// JSON on the wire as-is — llama.cpp's chat template re-renders every tool —
// and there is a FIXED preamble for enabling tool calling at all, which a flat
// multiplier cannot express. That fixed cost is why a tiny box looks wildly
// expensive per character while a large one looks cheap.
//
// Measured directly against the live endpoint on 2026-09-08 (same message,
// only `tools` differing, so nothing else contaminates the comparison):
//
//   box        chars   actual   model    err
//   core         719      390     440   +13%
//   notes      2,349      883     892    +1%
//   talk       2,749      895   1,004   +12%
//   calendar  15,535    4,512   4,555    +1%
//   files      8,170    2,190   2,509   +15%
//   contacts   6,038    1,650   1,917   +16%
//   deck       8,415    2,533   2,578    +2%
//
// So: tokens ≈ TOOL_PREAMBLE_TOKENS + chars/3.6. It never under-predicts and
// is at worst 16% high, which is the right direction for a budget — but only
// just. An earlier version of this used a flat 2.1x factor derived from the
// core box alone, which over-predicted the MCP boxes by up to 2x and made
// nc_calendar_create_event unreachable despite it fitting comfortably. An
// estimate that is too high silently withholds tools the hardware can afford,
// which is a quieter failure than one that is too low, not a safer one.
const TOOL_PREAMBLE_TOKENS = 240; // paid once per request that sends any tool
const TOOL_CHARS_PER_TOKEN = 3.6;

// The MARGINAL cost of these tools — the fixed preamble is deliberately not
// included, so per-box numbers stay additive and the caller adds the preamble
// exactly once for the whole request.
function estimateToolTokens(tools) {
  if (!Array.isArray(tools) || tools.length === 0) return 0; // no tools, no cost
  return Math.round(JSON.stringify(tools).length / TOOL_CHARS_PER_TOKEN);
}

// How many tools a model can be handed before the catalogue crowds out the
// conversation. This is a hardware/capability question, not a "what does this
// work need" question — which is precisely why box *selection* is per-project
// and only the cap looks at the model.
const TOOL_CAP_DEFAULT = 24;
const TOOL_CAP_SMALL = 12;

// The count cap is a separate question from the token budget: it guards
// against handing a small model too many CHOICES, which degrades tool
// selection accuracy regardless of how cheap the definitions are.
function toolCapFor(model) {
  // Parameter count in the model id (…-9B-…, …-4b-it…) is the only signal
  // available here, and local GGUF names carry it by convention. An
  // unrecognised name gets the roomier default: wrongly withholding tools is
  // a worse failure than sending a few more than ideal.
  const m = /(\d+(?:\.\d+)?)\s*[bB]\b/.exec(String(model || ''));
  if (m && Number(m[1]) <= 12) return TOOL_CAP_SMALL;
  return TOOL_CAP_DEFAULT;
}

// The budgets and the prefill target are explained where they are used, in createToolboxes.
const TOOL_TOKEN_BUDGET_DEFAULT = 8000;
const TOOL_TOKEN_BUDGET_SMALL = 5000;
const TOOL_PREFILL_TARGET_MS = 14000;

/**
 * @param {object} deps
 * @param {object[]} [deps.boxes]         extra built-in boxes (Kiwix, Drive) in offer order
 * @param {object|null} [deps.kiwixTools] { names:Set, execute(name,args) } or null
 * @param {object|null} [deps.driveTools] { names:Set, connected(user), execute(user,name,args) } or null
 * @param {() => object[]} deps.mcpBoxes  boxes MCP discovery found (live, not copied)
 * @param {() => Map} deps.mcpTools       name -> { readOnly, serverId } from discovery (the first server offering the name)
 * @param {() => Map} deps.mcpOffers      name -> Map(serverId -> { readOnly, serverId }): every server offering the name
 * @param {(id:string) => boolean} deps.offered   the ENABLED_TOOLBOXES filter
 * @param {object} deps.prefill           { budgetFor(model, targetMs), rateFor(model) }
 * @param {{run(store, fn), getStore()}} deps.scope   the per-request AsyncLocalStorage; { authn, workspace }
 * @param {(id:string) => object|null} deps.getProject
 * @param {object} deps.documentSources   { readPages(ws, projectId, file, start, end, offset, cap), notice(file) }
 * @param {() => object} deps.workspace
 * @param {(name, args, signal, serverId) => Promise<string>} deps.executeMcp   runs a discovered MCP tool on the
 *   server it was offered from (serverId; none means "the only server offering it"); reads the project it acts for from scope
 */
function createToolboxes({
  boxes = [], kiwixTools = null, driveTools = null, mcpBoxes = () => [], mcpTools = () => new Map(), mcpOffers = () => new Map(),
  offered = () => true, prefill, scope = { run: (_s, fn) => fn(), getStore: () => undefined }, getProject = () => null,
  documentSources, workspace = () => null, executeMcp = async (name) => `ERROR: unknown tool "${name}"`,
  // A coworker conversation's page tool (specialist-page-save.cjs): offered by the PROJECT, never by a box.
  specialistTools = null,
  // noevia#4159: whether an MCP server id answers off this server (diary-scope.cjs `remoteServer`).
  serverRemote = () => true,
  // noevia#4670: the account's storage connection (authService.getStorage), for the place a file tool touches. None: can't be judged.
  storageConnection = () => null,
} = {}) {
  // ── Toolboxes (master step 14) ────────────────────────────────────────────
  // Tools are no longer one flat global list. A *toolbox* is a named, selectable
  // set; a project picks which boxes it wants and the active list is resolved
  // per request. The seam exists so MCP-sourced tools can arrive as further
  // boxes without the chat loop changing shape — but it already earns its keep:
  // on the target hardware (a 9B model at ~14 tok/s) the catalogue is a real
  // per-turn cost paid on every message, not a rounding error.
  const TOOLBOXES = [
    {
      id: 'core',
      label: 'Core',
      description: 'Always-safe built-ins: the server clock, and full reads of this project\'s knowledge files.',
      source: 'builtin',
      tools: CORE_TOOLS,
      reads: ['get_current_time', 'read_project_file'],
    },
    ...boxes,
  ];

  const CONNECTOR_BOXES = new Set(['gdrive']);
  function connectedBoxes(user) { return user && driveTools && driveTools.connected(user) ? ['gdrive'] : []; }

  const DEFAULT_TOOLBOXES = ['core'];

  // Built-ins plus whatever MCP discovery found. Everything downstream — the
  // picker, the validator, the resolver — goes through here so an MCP box is
  // indistinguishable from a built-in one once it exists.
  function allToolboxes() {
    // Connector boxes are selected per account in chat, not by the operator's
    // ENABLED_TOOLBOXES list. Keep them resolvable even when omitted there.
    return [
      ...TOOLBOXES.filter((b) => CONNECTOR_BOXES.has(b.id) || offered(b.id)),
      ...mcpBoxes().filter((b) => offered(b.id)),
    ];
  }

  /** The built-in boxes this deployment offers (what the front adds the MCP boxes to for the picker and the permitted view). */
  function builtinToolboxes() {
    return TOOLBOXES.filter((b) => CONNECTOR_BOXES.has(b.id) || offered(b.id));
  }

  // A COUNT cap alone is the wrong unit, which only became clear once real MCP
  // tools arrived. Measured against the reference server: nc_calendar_create_event
  // is ~2,739 calibrated tokens while nc_notes_search_notes is 449. "12 tools"
  // therefore describes anything between ~250 and ~47,000 tokens of prompt. The
  // count cap still guards against overwhelming a small model with too many
  // CHOICES; this budget guards latency, which is the constraint that bites.
  //
  // The budget is NOT about running out of context. Measured 2026-09-08 on this
  // deployment: the model advertises a 262,144-token window and llama-server is
  // configured with n_ctx=32,768 — so context only becomes the limit at the full
  // 160-tool catalogue (39,791 tokens, which does 400). Everything below that
  // fits comfortably.
  //
  // What actually degrades is TIME TO FIRST TOKEN. Prefill runs at roughly
  // 360 tok/s (~2.75 ms/token) on this hardware, and the tool catalogue is
  // re-sent on EVERY message, so its cost is paid on every turn before the model
  // says a word:
  //
  //     0 tools      17 tok    0.2 s
  //     6 tools     924 tok    3.1 s
  //    12 tools   1,500 tok    4.5 s
  //    20 tools   4,161 tok   11.7 s
  //    30 tools   6,895 tok   21.2 s
  //
  // So the budget is really a latency target, and these numbers are it:
  // ~5,000 tokens is about 14 seconds of silence before the first word. That is
  // a lot, and it is the honest price of the full calendar box on this hardware
  // (measured: 4,512 tokens, 14.1 s). It is the dial to turn if turns feel slow.
  // Larger/remote models are not prefill-bound in the same way and get more.

  // What the budget is really expressing: how long the user waits, before the
  // model says anything, for the privilege of having tools available. The
  // catalogue is re-read on every message, so this is paid every turn.
  //
  // 14 seconds is a lot. It is the honest price of the full calendar box on this
  // hardware (4,512 tokens measured at ~360 tok/s prefill), and it is the dial to
  // turn if turns feel sluggish.

  // Log the fallback→measured switch once per model, not once per request.
  const announcedMeasured = new Set();

  // #1854: `scope` (`machine:<id>`) reads the prefill measured on that Inference machine, not this machine's.
  function toolTokenBudgetFor(model, scope) {
    // Measured, if we have watched enough real traffic for this model. This is
    // the honest answer: a budget in tokens derived from how fast THIS model on
    // THIS hardware actually reads, rather than from what its filename says.
    const measured = scope ? prefill.budgetFor(model, TOOL_PREFILL_TARGET_MS, scope) : prefill.budgetFor(model, TOOL_PREFILL_TARGET_MS);
    if (measured) {
      const announced = scope ? `${scope}\u0000${model}` : model;
      if (!announcedMeasured.has(announced)) {
        announcedMeasured.add(announced);
        const rate = Math.round((scope ? prefill.rateFor(model, scope) : prefill.rateFor(model)) * 1000);
        console.log(`[prefill] ${model}: measured ~${rate} tok/s; tool budget is now ${measured} tokens for a ${TOOL_PREFILL_TARGET_MS}ms target (was a filename guess)`);
      }
      // Clamped so a freak measurement cannot hand a small model the whole
      // catalogue or starve a fast one down to nothing.
      return Math.max(1500, Math.min(measured, 16000));
    }
    // Fallback until measured: parameter count in the model id is the only
    // signal available, and local GGUF names carry it by convention. It is a
    // guess, and it is why the measurement above exists — but it has to be
    // something on the very first request, before any traffic has been seen.
    const m = /(\d+(?:\.\d+)?)\s*[bB]\b/.exec(String(model || ''));
    if (m && Number(m[1]) <= 12) return TOOL_TOKEN_BUDGET_SMALL;
    return TOOL_TOKEN_BUDGET_DEFAULT;
  }

  // Resolve a project's selection into the list actually sent upstream. Unknown
  // box ids are ignored rather than fatal — a box can vanish when an MCP server
  // goes away, and that must degrade to fewer tools, not to a broken chat. Over
  // the cap the list is truncated, but never silently: the dropped names come
  // back so the caller can log them.
  function resolveTools(project, model, skip = () => false, { measureScope } = {}) {
    // An absent key means a project predating toolboxes: fall back to core so
    // upgrading does not silently disarm existing projects. An empty ARRAY is a
    // deliberate choice — the operator unticked every box — and must be honoured,
    // or the UI checkbox would lie about what it does.
    const wanted = require('./toolboxes-permitted.cjs').projectToolboxIds(project, DEFAULT_TOOLBOXES);
    const available = allToolboxes();
    const boxes = [];
    const candidates = [];
    const seen = new Set();
    // Which MCP server each offered name belongs to: the server of the box that won the name
    // (#865). A call is routed by it, so it reaches the server whose tool the model was shown,
    // never another server that happens to offer the same name. Built-in boxes have no server.
    const serverOf = new Map();
    for (const id of wanted) {
      const box = available.find((b) => b.id === id);
      if (!box) continue;
      boxes.push(box.id);
      for (const tool of box.tools) {
        const name = tool && tool.function && tool.function.name;
        if (!name || seen.has(name) || skip(name)) continue; // first box wins a name clash
        seen.add(name);
        candidates.push(tool);
        if (typeof box.server === 'string' && box.server) serverOf.set(name, box.server);
      }
    }
    // sbstndalton/noevia#2446: a coworker's conversation (its hidden project) is also offered the page tool.
    // Not in any box, so no other project or picker can list it; first, so a small budget keeps it.
    if (specialistTools && specialistTools.appliesTo(project) && !seen.has(specialistTools.NAME) && !skip(specialistTools.NAME)) {
      seen.add(specialistTools.NAME);
      candidates.unshift(specialistTools.TOOL);
    }
    // Two independent limits; whichever binds first stops the list. Tools are
    // taken in selection order, so the box a user picked first keeps its tools
    // when the budget runs out — a stable, explainable rule beats picking the
    // cheapest tools and silently reshaping what the model can do.
    const cap = toolCapFor(model);
    const budget = toolTokenBudgetFor(model, measureScope);
    const tools = [];
    const dropped = [];
    // Enabling tool calling at all costs a fixed preamble, so it is charged once
    // up front rather than smeared across the tools.
    let spent = candidates.length ? TOOL_PREAMBLE_TOKENS : 0;
    for (const tool of candidates) {
      const cost = estimateToolTokens([tool]);
      if (tools.length >= cap) { dropped.push(`${tool.function.name} (over ${cap}-tool cap)`); continue; }
      if (spent + cost > budget) { dropped.push(`${tool.function.name} (~${cost} tok, over ${budget} budget)`); continue; }
      tools.push(tool);
      spent += cost;
    }
    const routes = new Map();
    for (const tool of tools) if (serverOf.has(tool.function.name)) routes.set(tool.function.name, serverOf.get(tool.function.name));
    return { tools, dropped, boxes, cap, budget, estTokens: spent, routes };
  }

  // ── Tool permissions (master step 16) ────────────────────────────────────
  //
  // Once a tool can create a calendar event or send a Talk message, a small
  // local model that hallucinates an argument has consequences that a wrong
  // sentence does not. Reads run automatically; writes need a human.
  //
  // The classification lives HERE, per toolbox, not in the MCP server, because
  // MCP cannot be trusted to supply it: annotations.readOnlyHint is present on
  // only 70 of the reference server's 160 tools and absent on 90. It is a useful
  // signal and a useless guarantee.
  //
  // So the rule is: a tool is a WRITE unless noevia explicitly says otherwise.
  // A new or unrecognised tool is therefore gated by default — the failure mode
  // of an unnecessary prompt is an annoyed user, and the failure mode of a
  // missing one is deleted data.
  function readOnlyToolNames() {
    const names = new Set();
    const writes = new Set();
    const boxes = allToolboxes();
    for (const box of boxes) {
      const reads = new Set(box.reads || []);
      for (const tool of box.tools || []) {
        const name = tool?.function?.name;
        if (name && !reads.has(name)) writes.add(name);
      }
    }
    // If two boxes reuse a name and either declares it a write, keep the
    // approval gate. An unoffered box cannot declare an offered tool safe.
    for (const box of boxes) for (const n of (box.reads || [])) if (!writes.has(n)) names.add(n);
    return names;
  }

  function isWriteTool(name) {
    if (!readOnlyToolNames().has(name)) return true; // unknown ⇒ write
    // Our manifest says read-only. If the server itself claims the tool writes,
    // believe the server: the hint is unreliable when it is ABSENT, but a
    // positive "this is not read-only" is information we should not override.
    // A call is routed to the server whose box offered it (#865), and `mcpTools()` keeps only the
    // FIRST server's entry per name, so ask every server offering the name: any positive "this
    // writes" keeps the gate (the Rust front's snapshot_says_write does the same).
    const first = mcpTools().get(name);
    const offers = mcpOffers().get(name);
    const known = (first && first.readOnly === false) ? first
      : (offers ? [...offers.values()].find((o) => o && o.readOnly === false) : undefined);
    if (known) {
      console.warn(`[tools] ${name} is listed read-only in noevia but the MCP server reports it writes; treating as a write`);
      return true;
    }
    return false;
  }

  // Accept only ids that name a real box, so a stale selection persisted by an
  // older client cannot accumulate junk in the project record.
  function sanitizeToolboxes(value) {
    if (!Array.isArray(value)) return null;
    const ids = value.filter((v) => typeof v === 'string' && !CONNECTOR_BOXES.has(v) && allToolboxes().some((b) => b.id === v));
    return [...new Set(ids)];
  }

  async function runToolCall(project, name, rawArgs, allowed, signal, fail, { editTarget, chatKey, exchangeKey, routes, timeZone } = {}) {
    // A model can name a tool it was never offered — by hallucination, or from
    // a box the project has since deselected mid-conversation. Enforce the
    // resolved list here rather than trusting that whatever was sent upstream is
    // still what came back.
    if (allowed instanceof Set && !allowed.has(name)) {
      return fail(`ERROR: tool "${name}" is not enabled for this project`);
    }
    let args = {};
    try {
      args = rawArgs ? JSON.parse(rawArgs) : {};
    } catch {
      return fail(`ERROR: tool arguments were not valid JSON: ${String(rawArgs).slice(0, 200)}`);
    }
    // A syntactically valid JSON value like `null`, `42`, or `"x"` parses fine
    // but is not an arguments object; every tool below assumes it can read
    // properties off `args`, so treat anything else as a clean argument error
    // rather than letting it surface as an unhandled TypeError.
    if (typeof args !== 'object' || args === null || Array.isArray(args)) {
      return fail(`ERROR: tool arguments must be a JSON object: ${String(rawArgs).slice(0, 200)}`);
    }
    // The project this call acts for travels in the request scope, EXTENDING the current store
    // rather than replacing it, so the workspace and authn the rest of the call depends on
    // survive — and two interleaved chats each keep their own project (see the scope test).
    // An approved project file edit also carries the digest of the path its card showed (#648);
    // only noevia's own server receives it, inside its capability token.
    const tz = typeof timeZone === 'string' && timeZone.trim() ? timeZone.trim() : (scope.getStore()?.internalCallTimeZone || null);
    const runMcp = (serverId) => scope.run({ ...scope.getStore(), internalCallProject: project || null, internalEditTarget: typeof editTarget === 'string' ? editTarget : null, ...(tz ? { internalCallTimeZone: tz } : {}) }, () => executeMcp(name, args, signal, serverId));
    // A name the resolved list took from an MCP box goes to THAT box's server (#865), never to
    // whichever server or built-in first claims the name: the model was shown that server's tool.
    // Only where it was offered: an MCP tool of the same name that won the name (routes) keeps its own call.
    if (specialistTools && name === specialistTools.NAME && specialistTools.appliesTo(project) && !(routes instanceof Map && routes.has(name))) {
      return specialistTools.execute(project, args, { user: scope.getStore()?.authn?.user, chatKey: typeof chatKey === 'string' ? chatKey : null });
    }
    const route = routes instanceof Map ? routes.get(name) : undefined;
    if (typeof route === 'string' && route) return runMcp(route);
    if (kiwixTools?.names.has(name)) return kiwixTools.execute(name, args);
    // The chat travels along so a Drive update is checked against what THIS chat read (#659).
    if (driveTools?.names.has(name)) return driveTools.execute(scope.getStore()?.authn?.user, name, args, { chatKey: typeof chatKey === 'string' ? chatKey : null, exchangeKey: typeof exchangeKey === 'string' ? exchangeKey : null });
    if (name === 'get_current_time') {
      const tz = typeof args.timezone === 'string' && args.timezone ? args.timezone : undefined;
      const now = new Date();
      let formatted;
      try {
        formatted = tz
          ? new Intl.DateTimeFormat('en-GB', { timeZone: tz, dateStyle: 'full', timeStyle: 'long' }).format(now)
          : now.toString();
      } catch {
        return fail(`ERROR: unknown IANA timezone "${String(tz).slice(0, 64)}"`);
      }
      // #1603/#1602: the calendar facts for that zone's date, computed (ISO week, day of year, days left), so the
      // model neither derives them (week 41 for week 42) nor re-counts them for minutes. The zone is already valid here.
      const ct = require('./current-time-part.cjs');
      return `Current time: ${formatted}${tz ? ` (${tz})` : ''} | ISO: ${now.toISOString()} | ${ct.factsLine(ct.calendarFacts(now, tz || ct.serverTimeZone()))}`;
    }
    if (name === 'read_project_file') {
      // The stored name, or a unique trailing part of it (#642): one resolver shared with the
      // Project documents box and Skill tracking, confined to this project's own files.
      const found = require('./project-file-names.cjs').resolveProjectFile(project, args.name);
      if (!found.file) return fail(`ERROR: ${found.error}`);
      const f = found.file;
      const instructionSkills = require('./instruction-skills.cjs');
      if (instructionSkills.inspect(f, project)) return instructionSkills.read(project, f, getProject(project.id), args.offset ?? 0, TOOL_RESULT_CAP);
      if (f.attachment?.state === 'stored') return `${f.name}: original stored; readable contents are unavailable. Contents have not been read.`;
      // #586: a source whose text could not be read is never offered to the model as content.
      if (require('./source-readability.cjs').isWaiting(f)) return `${f.name}: this document is waiting to be read; document reading is not available yet and the file will be read automatically when it is. Its contents are not available yet and have not been read; do not treat it as empty.`;
      if (require('./source-readability.cjs').isUnreadable(f)) return `${f.name}: this file could not be read when it was added; its contents are unavailable. Contents have not been read.`;
      if (f.document && args.startPage !== undefined) {
        try {
          const out = documentSources.readPages(workspace(), project.id, f, args.startPage, args.endPage ?? args.startPage, args.offset ?? 0, TOOL_RESULT_CAP);
          return `${out.notice}\n${out.text}${out.nextOffset !== null ? '\nContinue with offset ' + out.nextOffset : ''}`;
        } catch (err) { return fail('ERROR: ' + err.message); }
      }
      const warning = documentSources.notice(f);
      // #3242: `offset` (UTF-16 units, as the length is counted) continues a long text, and a cut text names the
      // offset to continue with, as a document's pages do. An offset outside the text is refused.
      const text = f.content;
      const offset = args.offset ?? 0;
      if (!Number.isSafeInteger(offset) || offset < 0 || offset > text.length) return fail(`ERROR: Invalid offset for "${f.name}": use a whole number of characters from 0 to ${text.length}.`);
      // #2907: with NOEVIA_INAPP_CLIP_SAFE=1 the cut never ends on a halved pair, and the offset it
      // names is where it ended (read-cut.cjs).
      const end = require('./read-cut.cjs').pairSafeEnd(text, offset, Math.min(text.length, offset + TOOL_RESULT_CAP));
      return `${warning ? warning + "\n" : ""}File "${f.name}" (${text.length} chars${offset ? `, from offset ${offset}` : ''}):\n\n${text.slice(offset, end)}${end < text.length ? '\n…[truncated]\nContinue with offset ' + end : ''}`;
    }
    // Not a built-in and no route: if the name came from a discovered MCP box, the injected
    // executor runs it there — and refuses it if more than one server offers the name.
    if (mcpTools().has(name)) return runMcp(undefined);
    return fail(`ERROR: unknown tool "${name}"`);
  }

  // Returns the tool's text. `outcome.failed` (optional out-parameter) is set
  // explicitly: built-in errors flag themselves; delegated executors (Kiwix,
  // Drive, MCP) report failure with their own fixed prefixes ("ERROR: " /
  // "ERROR from tool: "), matched exactly and case-sensitively, so a successful
  // result that merely begins with the word "Error" is never a failure.
  /** Whether `name` goes to an MCP server that answers off this server, by the route the offer gave or the server that
   *  offers the name. A Drive tool is one; a built-in, a Kiwix tool or an unknown name is not. */
  function remoteMcp(name, options) {
    const route = options?.routes instanceof Map ? options.routes.get(name) : undefined;
    if (typeof route === 'string' && route) return serverRemote(route) === true;
    if (kiwixTools?.names.has(name)) return false;
    // The owner's Google account is off this server: Drive is held back like any remote tool (pending the owner's confirmation).
    if (driveTools?.names.has(name)) return true;
    const offered = mcpTools().get(name);
    return !!offered && serverRemote(offered.serverId) === true;
  }
  /** Why a remote tool may not run here, as the fixed answer to it, or null: a Diary scope or a chat that has used the Diary; any
   *  doubt about either holds it back too, but is not said to be the Diary. */
  async function diaryHold(project, chatKey, options) {
    const diary = require('./diary-scope.cjs');
    try {
      // The turn's own answer first (chat.cjs reads the space, the project and the chat id together); then the same
      // rule over what the call carries: the chat key as chat and as space, and the turn's space and project.
      if (options?.diaryScope === true) return diary.REMOTE_TOOL_TEXT;
      if (diary.isDiaryScope({ spaceId: chatKey, projectId: project?.id || options?.projectId, chatId: chatKey })) return diary.REMOTE_TOOL_TEXT;
      if (diary.isDiaryScope({ spaceId: options?.spaceId })) return diary.REMOTE_TOOL_TEXT;
      const used = await diary.diaryUse({ workspace: workspace(), chatId: chatKey, spaceId: chatKey, history: [] });
      return used === 'no' ? null : used === 'yes' ? diary.REMOTE_TOOL_TEXT : diary.REMOTE_TOOL_UNCHECKED_TEXT;
    } catch { return diary.REMOTE_TOOL_UNCHECKED_TEXT; }
  }

  async function executeToolCall(project, name, rawArgs, allowed, signal, outcome = {}, options = {}) {
    let flagged = false;
    const fail = (text) => { flagged = true; return text; };
    let text;
    try {
      // The fence is checked as the call is dispatched, and again at each delegated executor's outbound write.
      const fence = require('./tool-write-fence.cjs');
      // noevia#4074: the chat is marked before a Diary tool runs, so no pick can carry its result off this box
      // later. A call that cannot be marked is not run.
      const diary = require('./diary-scope.cjs');
      let unmarked = false;
      if (diary.isDiaryTool(name)) {
        try {
          diary.markDiaryTouched(workspace()?.dir, diary.markKey({ chatId: options?.chatKey }));
        } catch { unmarked = true; }
      }
      // noevia#4159: a tool that sends its request off this server is not run in a Diary scope or a chat that has used the
      // Diary (a Diary tool itself always runs: the model's own Diary use stays on this server).
      const remote = !unmarked && !diary.isDiaryTool(name) && remoteMcp(name, options);
      const heldBack = remote ? await diaryHold(project, options?.chatKey, options) : null;
      // noevia#4670: a file tool that touches the Diary folder, or can't be told not to, marks the chat the same way. A call that
      // is refused unread anyway (held back, or not offered) marks nothing: a mark is never taken back.
      const place = require('./diary-place.cjs');
      let unmarkedPlace = false;
      if (!unmarked && !heldBack && !(allowed instanceof Set && !allowed.has(name)) && place.touchesDiaryPlace(name, rawArgs, storageConnection)) {
        try {
          diary.markDiaryTouched(workspace()?.dir, diary.markKey({ chatId: options?.chatKey }));
        } catch { unmarkedPlace = true; }
      }
      if (unmarkedPlace) {
        outcome.notRun = true;
        text = fail(place.UNMARKED_TEXT);
      } else if (unmarked) {
        outcome.notRun = true;
        text = fail('ERROR: The Diary tool was not run, because this chat could not be marked as using the Diary. Nothing was read.');
      } else if (heldBack) {
        outcome.notRun = true;
        text = fail(heldBack);
      } else text = await fence.run(options?.writeFence, () => fence.send(() => runToolCall(project, name, rawArgs, allowed, signal, fail, options || {})));
    } catch (e) {
      if (e?.code !== require('./tool-write-fence.cjs').CODE) throw e;
      outcome.notRun = true;
      text = fail(`ERROR: ${e.message}`);
    }
    outcome.failed = flagged || (typeof text === 'string' && DELEGATED_FAILURE.test(text));
    return text;
  }

  return {
    TOOLBOXES, CONNECTOR_BOXES, DEFAULT_TOOLBOXES, connectedBoxes, allToolboxes, builtinToolboxes,
    toolTokenBudgetFor, resolveTools, readOnlyToolNames, isWriteTool, sanitizeToolboxes,
    executeToolCall,
  };
}

module.exports = {
  CORE_TOOLS, TOOL_RESULT_CAP, TOOL_PREAMBLE_TOKENS, TOOL_CHARS_PER_TOKEN, TOOL_CAP_DEFAULT, TOOL_CAP_SMALL,
  TOOL_TOKEN_BUDGET_DEFAULT, TOOL_TOKEN_BUDGET_SMALL, TOOL_PREFILL_TARGET_MS,
  estimateToolTokens, toolCapFor, createToolboxes,
};
