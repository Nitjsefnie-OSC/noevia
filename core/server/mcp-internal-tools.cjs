'use strict';

// The tools noevia offers over its own MCP server. Kept apart from index.cjs
// and from mcp-internal.cjs so the behaviour can be unit-tested against fakes:
// the transport and token machinery are one concern, what the tools DO is
// another.
//
// Every handler receives `(args, ctx)` where ctx.userId / ctx.projectId come
// from the verified capability token. Nothing here reads identity out of args,
// and no schema declares a user, project or tenant field, so a prompt-injected
// argument has nothing to aim at.
//
// Descriptions are terse on purpose. Two limits bind at resolve time —
// toolCapFor(model) and toolTokenBudgetFor(model) — and a box is all-or-nothing,
// so prose here is paid for on every request by the smallest model.

const MAX_TEXT_BYTES = 256 * 1024;
const { uploadPathFor, planEdit, targetDigest } = require('./project-edit-target.cjs');
const { clipSafe, pairSafeEnd } = require('./read-cut.cjs');

function requireProject(ports, ctx) {
  const project = ports.getProject(ctx.projectId);
  if (!project) throw new Error('this chat is not in a project, so there are no project files');
  return project;
}

// A new file's name is a plain name. A name with a folder part used to be cut down to its last part
// without a word (noevia#2945: `qa/dir.md` answered `Created "dir.md"`), so the model and the person
// believed in a path that was never made. It is refused instead, naming the plain name to use.
function cleanName(raw) {
  const given = String(raw || '').trim();
  const name = given.split('/').pop().split('\\').pop().trim().slice(0, 200);
  const plain = name && name !== '.' && name !== '..';
  if (/[/\\]/.test(given)) {
    throw new Error(`a file name cannot contain a folder ("/" or "\\")${plain ? `. Use a plain name such as "${name}"` : ''}`);
  }
  if (!plain) throw new Error('a filename is required');
  return name;
}

/** The file an edit changes (#648), pinned to the one the person approved.
 *
 *  Which files may be edited, and why the others may not, is planEdit (project-edit-target.cjs):
 *  connected uploads at their stored path and local uploads under their plain name; attached-folder
 *  files, originals, unreadable sources and partly read text are refused.
 *
 *  The chat loop resolves the name before it shows the approval card, puts that resolved path on
 *  the card, and mints this call's token carrying a digest of it (ctx.editTarget). Here the name
 *  is resolved again against the project as it is NOW; if it no longer lands on the approved file
 *  (a file was added, removed or renamed while the card was open) the edit is refused. An edit
 *  that arrives without a pin was never tied to a file on a card, so it is refused as well. */
function pinnedEdit(ports, project, args, ctx) {
  // Resolved exactly as the chat loop resolved it for the card, storage state included (#687).
  const plan = planEdit(project, args.name, { storageAccount: typeof ports.storageAccount === 'function' ? ports.storageAccount() : null });
  const pinned = ctx && typeof ctx.editTarget === 'string' ? ctx.editTarget : '';
  if (!pinned) throw new Error('this edit was not tied to a file when it was approved, so nothing was changed');
  if (pinned !== targetDigest(plan.target, plan.account)) throw new Error(`${JSON.stringify(String(args.name))} now refers to "${plan.target}", which is not the file that was approved. Nothing was changed; ask again.`);
  return plan;
}

/** Writes the new text over exactly `plan.file`. The write path refuses, and writes nothing, when
 *  the destination it would use is not that stored name (storage disconnected, say), when the
 *  file changed after it was read here, or when the copy in storage is no longer the version
 *  noevia read (changed, moved or deleted there since the last sync). */
function writeInPlace(ports, project, plan, text) {
  return ports.writeTextFile(project, plan.writeName, text, {
    expectName: plan.file.name,
    expectContent: String(plan.file.content || ''),
    expectAttachment: plan.file.attachment ? plan.file.attachment.id : null,
    // #687: a plain-named file moved into the project folder by this edit, at the approved path.
    ...(plan.adopt ? { adoptTo: plan.target, adoptAccount: plan.account } : {}),
  });
}

// noevia#2858: the in-app storage file tools. Listed only when the deployment offers them
// (ports.storageTools: NOEVIA_RUST_STORAGE_TOOLS=1 with NOEVIA_RUST_MCP_CALLS=1); the Rust front
// answers every call (noevia-rs storage_tools_call.rs) over the account's storage connection, with
// the Diary folder never read. This process never runs them: a call that reaches it is refused.
// Descriptions and schemas are noevia-rs crates/storage-tools' (tests/fixtures/storage-tools.v1.json).
const STORAGE_TOOL_DEFINITIONS = {
  storage_list_folder: {
    description: "List a folder in the person's connected storage. Paths are relative to the storage root.",
    schema: { type: 'object', properties: { path: { type: 'string', description: 'Folder path; empty or omitted for the storage root.' } }, additionalProperties: false },
  },
  storage_read_file: {
    description: "Read a text file from the person's connected storage. Paths are relative to the storage root.",
    schema: { type: 'object', properties: { path: { type: 'string', description: 'File path, e.g. "Notes/plan.md".' } }, required: ['path'], additionalProperties: false },
  },
  storage_find_files: {
    description: "Find files in the person's connected storage by name and/or extension, searching subfolders. Paths are relative to the storage root.",
    schema: { type: 'object', properties: { name: { type: 'string', description: 'Part of the file name.' }, extension: { type: 'string', description: 'File extension, e.g. "md".' }, folder: { type: 'string', description: 'Folder to search from; empty or omitted for the storage root.' } }, additionalProperties: false },
  },
  storage_write_file: {
    description: "Create or replace a text file in the person's connected storage. Changes their storage; needs their approval. Paths are relative to the storage root.",
    write: true,
    schema: { type: 'object', properties: { path: { type: 'string', description: 'File path, e.g. "Notes/plan.md".' }, content: { type: 'string', description: 'The whole file text.' }, mode: { type: 'string', enum: ['create', 'replace'], description: 'create: a new file only; replace: an existing file.' } }, required: ['path', 'content', 'mode'], additionalProperties: false },
  },
  storage_create_folder: {
    description: "Create a folder in the person's connected storage. Changes their storage; needs their approval. Paths are relative to the storage root.",
    write: true,
    schema: { type: 'object', properties: { path: { type: 'string', description: 'Folder path, e.g. "Notes/2026".' } }, required: ['path'], additionalProperties: false },
  },
  storage_delete_file: {
    description: "Delete a file (not a folder) from the person's connected storage. Changes their storage; needs their approval. Paths are relative to the storage root.",
    write: true,
    schema: { type: 'object', properties: { path: { type: 'string', description: 'File path, e.g. "Notes/old.md".' } }, required: ['path'], additionalProperties: false },
  },
};

// L38 PR 6: the agent schedule tools. Listed only when the deployment passes ports.schedules
// (NOEVIA_AGENT_SCHEDULE_TOOLS=1: index.cjs asks the Rust server's private /v1/agent-schedules route, which holds
// the schedules and does the reading of the phrase). This process never parses a time or stores a schedule.
// schedule_preview reads nothing and writes nothing; schedule_create is a write, so it stops at the approval card,
// where the person sees the exact words and the time zone they are about to approve.
const SCHEDULE_TOOL_DEFINITIONS = {
  schedule_preview: {
    description: "Work out when a recurring schedule would run, without saving anything. Give the person's own words for the time, for example \"every weekday at 8\". Returns the reading, the rule in words and the next run in local time, or says what is unclear.",
    schema: { type: 'object', properties: {
      when: { type: 'string', description: 'The time in plain words, e.g. "every weekday at 8", "every Monday 9:30", "brief me every day at 7am".' },
      task: { type: 'string', description: 'What the agent should do each time (leave out for the daily brief).' },
      timeZone: { type: 'string', description: "The person's own IANA time zone, e.g. America/New_York (required; ask them if you do not know it)." },
    }, required: ['when', 'timeZone'], additionalProperties: false },
  },
  schedule_create: {
    description: 'Create a recurring scheduled agent task, or set the time of the daily brief. Changes their schedules; needs their approval. Use schedule_preview first when the time is not clear.',
    write: true,
    schema: { type: 'object', properties: {
      when: { type: 'string', description: 'The time in plain words, e.g. "every weekday at 8", "every Monday 9:30", "brief me every day at 7am".' },
      task: { type: 'string', description: 'What the agent should do each time (leave out for the daily brief).' },
      timeZone: { type: 'string', description: "The person's own IANA time zone, e.g. America/New_York (required; ask them if you do not know it). It is shown on the approval card." },
    }, required: ['when', 'timeZone'], additionalProperties: false },
  },
};

/** The answer as text for the model: the reading and the next run, or what would settle an unclear phrase. */
function scheduleText(out, created) {
  if (!out || typeof out !== 'object') throw new Error('the schedules are not available on this server right now');
  if (out.ok !== true) {
    const hints = Array.isArray(out.suggestions) && out.suggestions.length ? ` Try: ${out.suggestions.join(' / ')}.` : '';
    return `Nothing was scheduled. ${String(out.error || 'That could not be read as a schedule.')}${hints}`;
  }
  if (created) {
    const s = out.schedule || {};
    return `Scheduled: ${s.description || s.rule} (${s.timezone || 'no zone'}). Next run ${s.nextRun || 'not set'}. The person can pause or change it on the Agents page.`;
  }
  const p = out.parsed || {};
  return `${p.confirmation || p.description || 'Read as a schedule.'} Next run ${p.nextRun || 'not set'}. Nothing is saved until schedule_create is approved.`;
}

// The server's own limits (agent_schedule::MAX_PHRASE, agent_schedules MAX_PROMPT).
const MAX_SCHEDULE_WHEN = 600;
const MAX_SCHEDULE_TASK = 8192;

// Controls (other than a new line and a tab), zero-width and direction marks, bidi overrides and isolates, line and paragraph
// separators, the byte-order mark and Unicode tag characters (U+E0000-U+E007F): never in what is shown, sent or saved, so the
// approval card shows what is saved (the server strips the same set: agent_schedules.rs `strip_hidden` and chat-turn gate.rs).
const HIDDEN = /[\u0000-\u0008\u000B-\u001F\u007F-\u009F\u061C\u200B-\u200F\u2028-\u202E\u2060-\u2069\uFEFF\u{E0000}-\u{E007F}]/gu;
const stripHidden = (v) => String(v).replace(HIDDEN, '');

const SCHEDULE_ARG_TOOLS = new Set(['schedule_create', 'schedule_preview']);
const SCHEDULE_TRIM_FIELDS = new Set(['when', 'task', 'timeZone']);

function stripHiddenDeep(v, trim) {
  if (typeof v === 'string') {
    const s = stripHidden(v);
    const out = trim ? s.trim() : s;
    return [out, out !== v];
  }
  if (Array.isArray(v)) {
    let changed = false;
    const out = v.map((item) => {
      const [c, ch] = stripHiddenDeep(item, false);
      if (ch) changed = true;
      return c;
    });
    return [out, changed];
  }
  if (v && typeof v === 'object') {
    let changed = false;
    const out = {};
    for (const [k, val] of Object.entries(v)) {
      const ck = stripHidden(k);
      const [cv, ch] = stripHiddenDeep(val, false);
      if (ck !== k || ch) changed = true;
      out[ck] = cv;
    }
    return [out, changed];
  }
  return [v, false];
}

/** Strip hidden characters from `schedule_create` / `schedule_preview` tool arguments before emitting
 *  `tool` / `tool_pending` or running the tool, so the approval card text equals the stored text.
 *  Every other tool is returned unchanged. */
function cleanScheduleArgs(name, rawArgs) {
  if (!SCHEDULE_ARG_TOOLS.has(name) || typeof rawArgs !== 'string' || !rawArgs) return rawArgs;
  let parsed;
  try { parsed = JSON.parse(rawArgs); } catch { return stripHidden(rawArgs); }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return stripHidden(rawArgs);
  let changed = false;
  const out = {};
  for (const [k, val] of Object.entries(parsed)) {
    const ck = stripHidden(k);
    const [cv, ch] = stripHiddenDeep(val, SCHEDULE_TRIM_FIELDS.has(ck));
    if (ck !== k || ch) changed = true;
    out[ck] = cv;
  }
  if (!changed && stripHidden(rawArgs) === rawArgs) return rawArgs;
  try { return JSON.stringify(out); } catch { return stripHidden(rawArgs); }
}

function scheduleTools(ports) {
  const call = (op) => async (args) => {
    const when = stripHidden(args.when == null ? '' : args.when).trim();
    if (!when) throw new Error('when must not be empty');
    const timeZone = args.timeZone == null ? '' : String(args.timeZone).trim();
    if (!timeZone) throw new Error('timeZone is required: the IANA time zone of the person, e.g. America/New_York. Ask them if you do not know it.');
    if (timeZone.length > 64) throw new Error('timeZone is not a time zone name');
    // Nothing is cut: a task or time longer than the server takes is refused, so what is saved is what the approval card showed.
    if (when.length > MAX_SCHEDULE_WHEN) throw new Error(`when is too long (at most ${MAX_SCHEDULE_WHEN} characters)`);
    const task = args.task == null ? '' : stripHidden(args.task).trim();
    if (task.length > MAX_SCHEDULE_TASK) throw new Error(`task is too long (${task.length} characters; at most ${MAX_SCHEDULE_TASK})`);
    const out = await ports.schedules({ op, when, task: task || undefined, timeZone });
    return scheduleText(out, op === 'create');
  };
  return Object.fromEntries(Object.entries(SCHEDULE_TOOL_DEFINITIONS).map(([name, d]) => [name, { ...d, handler: call(name === 'schedule_create' ? 'create' : 'preview') }]));
}

function storageTools() {
  return Object.fromEntries(Object.entries(STORAGE_TOOL_DEFINITIONS).map(([name, d]) => [name, {
    ...d,
    handler: async () => { throw new Error('the storage tools are not available on this server right now'); },
  }]));
}

// #3243: project_search's word-for-word pass. ASCII letters fold to lower case and nothing else changes, so a
// position in the folded text is the same position in the text (noevia-rs inapp_search.rs folds the same way).
const LITERAL_FILES = 5;
const LITERAL_CONTEXT = 300;
const foldAscii = (s) => s.replace(/[A-Z]/g, (c) => c.toLowerCase());
const highHalf = (u) => u >= 0xd800 && u <= 0xdbff;
const lowHalf = (u) => u >= 0xdc00 && u <= 0xdfff;
/** The first match of `query` in each of the project's texts (at most LITERAL_FILES files, in the project's
 *  order) with up to LITERAL_CONTEXT characters around it; an excerpt never halves a surrogate pair. */
function literalMatches(project, query) {
  const needle = foldAscii(query);
  const out = [];
  for (const f of project.files || []) {
    if (out.length >= LITERAL_FILES) break;
    if (!f || typeof f !== 'object' || typeof f.name !== 'string') continue;
    const text = f.content;
    if (typeof text !== 'string' || !text) continue;
    const at = foldAscii(text).indexOf(needle);
    if (at < 0) continue;
    let start = Math.max(0, at - LITERAL_CONTEXT);
    let end = Math.min(text.length, at + needle.length + LITERAL_CONTEXT);
    if (start > 0 && lowHalf(text.charCodeAt(start)) && highHalf(text.charCodeAt(start - 1))) start -= 1;
    if (end < text.length && highHalf(text.charCodeAt(end - 1)) && lowHalf(text.charCodeAt(end))) end += 1;
    out.push({ file: f.name, body: `${start > 0 ? '…' : ''}${text.slice(start, end)}${end < text.length ? '…' : ''}` });
  }
  return out;
}

function createInternalTools(ports) {
  const cap = ports.cap || 8000;
  const clip = (text) => {
    const s = String(text == null ? '' : text);
    return s.length > cap ? `${s.slice(0, cap)}\n…[truncated]` : s;
  };
  // noevia#2853/#2854, the project tools only, behind NOEVIA_INAPP_CLIP_SAFE=1 (off by default; the
  // Rust front's in-app tools read the same switch, so both sides answer alike): the cut never ends on
  // the first half of a surrogate pair (that lone half made the reply fail as "could not be checked"),
  // and the search's no-match answer, which quotes the query, is clipped too.
  const clipProject = (text) => {
    if (!clipSafe()) return clip(text);
    const s = String(text == null ? '' : text);
    return s.length > cap ? `${s.slice(0, pairSafeEnd(s, 0, cap))}\n…[truncated]` : s;
  };

  return {
    // ── Diary ────────────────────────────────────────────────────────────
    //
    // Reads always. One write, diary_append, exists only when the deployment turns on
    // features.diaryMcpWrite (D10) and passes ports.diaryAppend: it adds a new note to
    // TODAY through the sidecar's journaled append endpoint. It cannot edit, delete or
    // target a past day, and like every write it runs only after the approval card.
    diary_read_today: {
      description: "Read today's diary entries.",
      schema: { type: 'object', properties: {}, required: [] },
      handler: async (_args, ctx) => {
        const tz = typeof ctx?.timeZone === 'string' && ctx.timeZone.trim() ? ctx.timeZone.trim() : '';
        const day = await ports.diary(tz ? `/day?tz=${encodeURIComponent(tz)}` : '/day');
        const parts = [];
        if (day.standing) parts.push(`Standing notes:\n${day.standing}`);
        parts.push(`${day.day || 'Today'}:\n${day.today_log || '(nothing written yet today)'}`);
        return clip(parts.join('\n\n'));
      },
    },
    diary_read_month: {
      description: 'Read one month of diary entries. month is YYYY-MM.',
      schema: { type: 'object', properties: { month: { type: 'string', description: 'YYYY-MM' } }, required: ['month'] },
      handler: async (args) => {
        const month = String(args.month || '').trim();
        if (!/^\d{4}-\d{2}$/.test(month)) throw new Error('month must look like 2026-09');
        const out = await ports.diary(`/day?month=${encodeURIComponent(month)}`);
        return clip(out.log || `(no entries in ${month})`);
      },
    },
    diary_list_months: {
      description: 'List the months that have diary entries.',
      schema: { type: 'object', properties: {}, required: [] },
      handler: async () => {
        const out = await ports.diary('/months');
        const months = Array.isArray(out.months) ? out.months : [];
        if (!months.length) return 'The diary has no entries yet.';
        return clip(months.map((m) => (typeof m === 'string' ? m : (m && (m.month || m.id)))).filter(Boolean).join(', '));
      },
    },

    ...(typeof ports.diaryAppend === 'function' ? {
      diary_append: {
        description: "Add a new note to today's diary entry. Cannot change earlier entries.",
        write: true,
        schema: { type: 'object', properties: {
          text: { type: 'string', description: 'the note, plain text' },
          title: { type: 'string', description: 'short one-line heading' },
          timezone: { type: 'string', description: "IANA timezone for today's date" },
        }, required: ['text'] },
        handler: async (args, ctx) => {
          const text = String(args.text == null ? '' : args.text).trim();
          if (!text) throw new Error('there is nothing to add');
          if (text.length > 8000) throw new Error('that note is too long; keep it under 8000 characters');
          const title = args.title == null ? undefined : String(args.title).trim().slice(0, 80) || undefined;
          const turnTz = typeof ctx?.timeZone === 'string' && ctx.timeZone.trim() ? ctx.timeZone.trim() : undefined;
          const timezone = args.timezone ? String(args.timezone) : turnTz;
          const out = await ports.diaryAppend({ text, title, timezone });
          return out.queued
            ? `The note for ${out.day} is saved in the Diary's write queue and will be added when storage accepts writes.`
            : `Added a note to the diary for ${out.day}.`;
        },
      },
    } : {}),

    // ── Project documents ────────────────────────────────────────────────
    project_list_files: {
      description: "List the files attached to this chat's project.",
      schema: { type: 'object', properties: {}, required: [] },
      handler: async (_args, ctx) => {
        const project = requireProject(ports, ctx);
        const files = Array.isArray(project.files) ? project.files : [];
        if (!files.length) return 'This project has no files attached.';
        return clipProject('Pass a name exactly as shown (or just its file name, when unique) to project_read_file.\n' + files.map((f) => {
          const kind = f.source ? `from folder ${f.source}` : f.document ? 'document' : 'text';
          // #1806: the saved length of a text in its own file; the text is not read to list it.
          const size = require('./source-text.cjs').isExternal(f) || typeof f.content === 'string' ? `${require('./source-text.cjs').textLength(f)} chars` : 'no readable text';
          return `${f.name} — ${kind}, ${size}`;
        }).join('\n'));
      },
    },
    project_read_file: {
      description: 'Read one project file by its listed name (or file name, if unique). Use offset to continue a long file.',
      schema: { type: 'object', properties: {
        name: { type: 'string' },
        offset: { type: 'integer', description: 'characters to skip' },
        startPage: { type: 'integer', description: 'first page, for documents' },
        endPage: { type: 'integer' },
      }, required: ['name'] },
      // Delegates to the existing read_project_file branch so document paging,
      // instruction skills and the result cap behave identically to the
      // built-in tool rather than drifting into a second implementation.
      handler: async (args, ctx) => ports.readProjectFile(requireProject(ports, ctx), args),
    },
    project_search: {
      description: "Search this project's files for a phrase and return matching excerpts.",
      schema: { type: 'object', properties: { query: { type: 'string' } }, required: ['query'] },
      handler: async (args, ctx) => {
        const project = requireProject(ports, ctx);
        const query = String(args.query || '').trim();
        if (!query) throw new Error('a query is required');
        // An empty result from a deployment with no index reads to the model as
        // "there is nothing there", which is a different and wrong answer.
        if (!ports.ragAvailable()) {
          const words = literalMatches(project, query);
          if (words.length) return clipProject(words.map((h) => `[from ${h.file}] ${h.body}`).join('\n\n'));
          return 'Retrieval is not available on this deployment, so the project could not be searched. Read a file by name instead.';
        }
        // A stale index row can outlive the file it came from; the project's
        // current file list is the authority on what is attached. #2853: with the switch, a
        // malformed list is noticed before anything is searched.
        const safe = clipSafe();
        const presentNow = () => new Set((project.files || []).map((f) => f.name));
        const early = safe ? presentNow() : null;
        const hits = await ports.search(project.id, query, ctx.userId);
        const present = early || presentNow();
        // #3243: a small file is stored whole for direct injection and never embedded, so the vector search
        // cannot find its text, and an exact phrase can score under the search's floor. The project's own
        // texts are also searched word for word (ASCII case folded); those excerpts come first, and a
        // search hit that only repeats one of them is left out.
        const words = literalMatches(project, query);
        const needle = foldAscii(query);
        const covered = new Set(words.map((h) => h.file));
        const usable = [...words, ...hits.filter((h) => present.has(h.file) && !(covered.has(h.file) && foldAscii(String(h.body)).includes(needle)))];
        if (!usable.length) {
          const none = `Nothing in this project matched "${query}".`;
          return safe ? clipProject(none) : none;
        }
        return clipProject(usable.map((h) => `[from ${h.file}] ${h.body}`).join('\n\n'));
      },
    },

    // ── Project writes: gated, and narrow on purpose ─────────────────────
    project_create_file: {
      description: 'Create a new text file in this project.',
      write: true,
      schema: { type: 'object', properties: { name: { type: 'string' }, text: { type: 'string' } }, required: ['name', 'text'] },
      handler: async (args, ctx) => {
        const project = requireProject(ports, ctx);
        const name = cleanName(args.name);
        const text = String(args.text == null ? '' : args.text);
        if (Buffer.byteLength(text) > MAX_TEXT_BYTES) throw new Error('that text is too large to write in one call');
        // An upload into the project folder is stored under its path, so this bare name may
        // already exist there; creating it again would silently overwrite that upload.
        if ((project.files || []).some((f) => f.name === name || f.name === uploadPathFor(project, name))) throw new Error(`"${name}" already exists. Use project_append_file or project_replace_text.`);
        await ports.writeTextFile(project, name, text);
        return `Created "${name}" (${text.length} chars).`;
      },
    },
    project_append_file: {
      // #659: named as the tool for the project's own files (uploads included), so the model does
      // not reach for a Google Drive tool when the user means a file listed in the project.
      description: 'Add text to the end of a file in this project, uploads included. Use this, not Google Drive, for project files.',
      write: true,
      schema: { type: 'object', properties: { name: { type: 'string' }, text: { type: 'string' } }, required: ['name', 'text'] },
      handler: async (args, ctx) => {
        const project = requireProject(ports, ctx);
        const plan = pinnedEdit(ports, project, args, ctx);
        const file = plan.file;
        const addition = String(args.text == null ? '' : args.text);
        if (!addition) throw new Error('there is nothing to append');
        // The addition starts on its own line. A text that already begins with a line break brings
        // its own (noevia#2946: a second one was added and left out of the count); when one is added
        // here the reply says so, since the count is the text's own length.
        const current = file.content || '';
        const sep = !current || current.endsWith('\n') || addition.startsWith('\n') ? '' : '\n';
        const next = `${current}${sep}${addition}`;
        if (Buffer.byteLength(next) > MAX_TEXT_BYTES) throw new Error('that would make the file too large to write in one call');
        await writeInPlace(ports, project, plan, next);
        return `Appended ${addition.length} chars to "${plan.target}"${sep ? ' on a new line (one line break added)' : ''}.`;
      },
    },
    project_replace_text: {
      // Find/replace with an expected count, NOT a whole-file rewrite. A small
      // model asked to regenerate a long file silently drops parts of it, and
      // an approval card whose argument is the entire file is unreadable — so
      // the gate stops working exactly where it matters most.
      description: 'Replace exact text in a project file or upload (not Google Drive). expectedCount: matches to require.',
      write: true,
      schema: { type: 'object', properties: {
        name: { type: 'string' },
        find: { type: 'string' },
        replace: { type: 'string' },
        expectedCount: { type: 'integer', description: 'how many matches you expect; defaults to 1' },
      }, required: ['name', 'find', 'replace'] },
      handler: async (args, ctx) => {
        const project = requireProject(ports, ctx);
        const plan = pinnedEdit(ports, project, args, ctx);
        const file = plan.file;
        const find =String(args.find == null ? '' : args.find);
        if (!find) throw new Error('find must not be empty');
        const replace = String(args.replace == null ? '' : args.replace);
        const content = String(file.content || '');
        const parts = content.split(find);
        const found = parts.length - 1;
        const expected = args.expectedCount === undefined ? 1 : Number(args.expectedCount);
        if (!Number.isInteger(expected) || expected < 1) throw new Error('expectedCount must be a positive whole number');
        // Mismatch errors WITHOUT writing: the count is the model's statement
        // of what it believes the file contains, and a wrong belief is exactly
        // when not to edit.
        if (found !== expected) {
          throw new Error(found === 0
            ? `that exact text is not in "${file.name}", so nothing was changed`
            : `expected ${expected} match${expected === 1 ? '' : 'es'} but found ${found} in "${file.name}", so nothing was changed`);
        }
        const next = parts.join(replace);
        if (Buffer.byteLength(next) > MAX_TEXT_BYTES) throw new Error('that would make the file too large to write in one call');
        await writeInPlace(ports, project, plan, next);
        return `Replaced ${found} occurrence${found === 1 ? '' : 's'} in "${plan.target}".`;
      },
    },

    ...(ports.storageTools === true ? storageTools() : {}),
    ...(typeof ports.schedules === 'function' ? scheduleTools(ports) : {}),
  };
}

/** An ISO timestamp for `date` carrying the UTC offset of an IANA zone (server zone if absent). */
function isoWithOffset(date, timeZone) {
  if (!timeZone) {
    const offset = -date.getTimezoneOffset();
    return formatIso(date, offset);
  }
  let parts;
  try { parts = new Intl.DateTimeFormat('en-US', { timeZone, hourCycle: 'h23', year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit' }).formatToParts(date); }
  catch { throw new Error(`unknown IANA timezone "${timeZone}"`); }
  const get = (t) => Number(parts.find((p) => p.type === t).value);
  const asUtc = Date.UTC(get('year'), get('month') - 1, get('day'), get('hour'), get('minute'), get('second'));
  return formatIso(date, Math.round((asUtc - Math.floor(date.getTime() / 1000) * 1000) / 60000));
}
function formatIso(date, offsetMinutes) {
  const local = new Date(date.getTime() + offsetMinutes * 60000);
  const sign = offsetMinutes >= 0 ? '+' : '-';
  const abs = Math.abs(offsetMinutes);
  return `${local.toISOString().slice(0, 19)}${sign}${String(Math.floor(abs / 60)).padStart(2, '0')}:${String(abs % 60).padStart(2, '0')}`;
}

module.exports = { createInternalTools, MAX_TEXT_BYTES, isoWithOffset, STORAGE_TOOL_DEFINITIONS, SCHEDULE_TOOL_DEFINITIONS, stripHidden, cleanScheduleArgs };
