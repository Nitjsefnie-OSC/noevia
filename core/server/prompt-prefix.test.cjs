'use strict';
// Unit, determinism-property, and synthetic prefix-stability harness for
// NOEVIA_STABLE_SYSTEM_PREFIX and NOEVIA_STABLE_TOOL_SCHEMA (all synthetic data,
// zero model calls, zero network, zero dav-parse.wasm dependency).

const test = require('node:test');
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const prefix = require('./prompt-prefix.cjs');
const runtimeIdentity = require('./runtime-identity.cjs');

// Simple deterministic tokenizer stand-in (splits words, numbers, and punctuation).
function estimateTokens(text) {
  if (!text) return [];
  return String(text).match(/[A-Za-z0-9_]+|[^\sA-Za-z0-9_]/g) || [];
}

function longestCommonPrefixBytes(a, b) {
  const ba = Buffer.from(a, 'utf8');
  const bb = Buffer.from(b, 'utf8');
  const limit = Math.min(ba.length, bb.length);
  let i = 0;
  while (i < limit && ba[i] === bb[i]) i++;
  return i;
}

function longestCommonPrefixTokens(a, b) {
  const ta = estimateTokens(a);
  const tb = estimateTokens(b);
  const limit = Math.min(ta.length, tb.length);
  let i = 0;
  while (i < limit && ta[i] === tb[i]) i++;
  return { shared: i, totalA: ta.length, totalB: tb.length, ratio: ta.length ? i / ta.length : 1 };
}

function sha256(text) {
  return crypto.createHash('sha256').update(text, 'utf8').digest('hex');
}

// Deterministic PRNG (mulberry32) for repeatable property tests.
function rng(seed) {
  let s = seed >>> 0;
  return () => {
    s = (s + 0x6d2b79f5) >>> 0;
    let t = Math.imul(s ^ (s >>> 15), 1 | s);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function shuffle(arr, rand) {
  const out = [...arr];
  for (let i = out.length - 1; i > 0; i--) {
    const j = Math.floor(rand() * (i + 1));
    [out[i], out[j]] = [out[j], out[i]];
  }
  return out;
}

function permuteObjectKeys(value, rand) {
  if (Array.isArray(value)) return value.map((v) => permuteObjectKeys(v, rand));
  if (!value || typeof value !== 'object') return value;
  const keys = shuffle(Object.keys(value), rand);
  const out = {};
  for (const k of keys) out[k] = permuteObjectKeys(value[k], rand);
  return out;
}

function makeSyntheticTools() {
  return [
    {
      type: 'function',
      function: {
        description: 'Search synthetic web index.',
        parameters: {
          required: ['query'],
          type: 'object',
          properties: {
            query: { description: 'Query text', type: 'string' },
            limit: { minimum: 1, type: 'integer', description: 'Max hits' },
          },
        },
        name: 'web_search',
      },
    },
    {
      type: 'function',
      function: {
        name: 'read_project_file',
        description: 'Read a synthetic project file.',
        parameters: {
          type: 'object',
          properties: {
            offset: { type: 'integer', description: 'Byte offset' },
            name: { type: 'string', description: 'File name' },
          },
          required: ['name'],
        },
      },
    },
    {
      type: 'function',
      function: {
        name: 'get_current_time',
        description: 'Return current synthetic date.',
        parameters: { properties: {}, type: 'object' },
      },
    },
    {
      type: 'function',
      function: {
        name: 'create_note',
        description: 'Create a synthetic note.',
        parameters: {
          type: 'object',
          properties: {
            title: { type: 'string' },
            body: { type: 'string' },
            tags: { type: 'array', items: { type: 'string' } },
          },
          required: ['title', 'body'],
        },
      },
    },
  ];
}

// Simulate chat.cjs request body assembly for one synthetic turn/round.
function buildSyntheticChatRequest({
  stableSystemPrefix,
  stableToolSchema,
  stableParts,
  dynamicParts,
  history,
  userMessage,
  tools,
  skills = [],
  finalPass = false,
  dropSearchTools = false,
  forcedTool = null,
  routeNote = '',
  templateToolsOff = false,
}) {
  const orderedSkills = stableSystemPrefix ? prefix.stableSortSkills(skills) : skills;
  const skillIndex = orderedSkills.length
    ? 'Available skills:\n' + orderedSkills.map((s) => JSON.stringify(s)).join('\n')
    : '';
  const allStable = [...stableParts, ...(skillIndex ? [skillIndex] : [])];
  const allDynamic = [...dynamicParts, ...(routeNote ? [routeNote] : [])];

  let activeTools = stableToolSchema ? prefix.stabilizeTools(tools) : tools;
  if (dropSearchTools && !stableToolSchema) {
    activeTools = activeTools.filter((t) => !/search|extract/i.test(t?.function?.name || ''));
  }

  let msgs = [...history, { role: 'user', content: userMessage }];
  let sys;
  if (stableSystemPrefix) {
    const placed = prefix.attachDynamicContext(msgs, allDynamic, userMessage);
    if (placed.attached) {
      msgs = placed.messages;
      sys = allStable.join('\n\n');
    } else {
      sys = [...allStable, ...allDynamic].join('\n\n');
    }
  } else {
    sys = [...allStable, ...allDynamic].join('\n\n');
  }

  let messages = sys ? [{ role: 'system', content: sys }, ...msgs] : msgs;
  const identityTools = stableToolSchema ? prefix.stabilizeTools(tools) : tools;
  const identityNote = runtimeIdentity.part({
    model: 'synthetic-qwen-35b',
    local: true,
    toolsOffered: identityTools.length > 0,
    boundTools: runtimeIdentity.boundToolsFromSchemas(identityTools),
  });
  messages = messages.map((m, i) => (i === 0 && m.role === 'system' ? { ...m, content: `${m.content}\n\n${identityNote}` } : m));

  const roundTools = prefix.roundToolFields({
    activeTools,
    templateToolsOff,
    finalPass,
    forceChoice: forcedTool ? { tool_choice: { type: 'function', function: { name: forcedTool } } } : null,
    stable: stableToolSchema,
  });
  messages = runtimeIdentity.syncCapabilityInMessages(messages, roundTools.outgoingTools);

  const body = {
    model: 'synthetic-qwen-35b',
    max_tokens: 1024,
    stream: true,
    ...roundTools.fields,
    messages,
  };
  return { body, serialized: JSON.stringify(body), renderedPrompt: renderPromptOrder(body) };
}

// Render in llama.cpp chat-template order: tools header -> system -> conversation messages.
function renderPromptOrder(body) {
  const parts = [];
  if (body.tools) parts.push(`<tools>${JSON.stringify(body.tools)}</tools>`);
  for (const m of body.messages || []) {
    parts.push(`<|im_start|>${m.role}\n${typeof m.content === 'string' ? m.content : JSON.stringify(m.content)}<|im_end|>`);
  }
  return parts.join('\n');
}

function make10TurnScenario() {
  const stableParts = [
    'You are working with a synthetic workspace configuration.',
    'Answer directly, cite synthetic sources when used, and follow safety rules.',
    'Today is Monday, 21 December 2026 (UTC). Calendar facts: ISO week 52 of 2026.',
    'Project goal: summarize synthetic engineering documentation accurately.',
    'Project instructions (follow closely):\nUse clear bullet points and exact synthetic identifiers.',
  ];
  const skills = [
    { file: 'zeta-review.md', name: 'Zeta Review', description: 'Check synthetic checklists.' },
    { file: 'alpha-notes.md', name: 'Alpha Notes', description: 'Format synthetic notes.' },
  ];
  const baseTools = makeSyntheticTools();
  const turns = [];
  for (let i = 1; i <= 10; i++) {
    turns.push({
      userMessage: `Synthetic question ${i}: explain topic ${i} from the project corpus.`,
      assistantReply: `Synthetic answer ${i}: ` + 'detailed factual explanation sentence for synthetic topic. '.repeat(24),
      dynamicParts: [
        `[untrusted recent Code tasks] - "Synthetic task ${i}" (done, branch feat/synth-${i})`,
        `Relevant knowledge-file excerpts for this message:\n` + `Synthetic excerpt ${i}: `.repeat(4) + 'reference paragraph about component alpha and beta. '.repeat(20),
        ...(i % 3 === 0 ? [`The user just attached "pending-${i}.pdf", but it was not finished processing in time.`] : []),
        ...(i % 4 === 0 ? [`"queued-${i}.docx" is waiting to be read (document reading is not available yet).`] : []),
        `Source text was truncated for this reply: "manual-${i}.txt" is 40,000 characters long and this reply read only 2,400 characters of it.`,
        ...(i % 2 === 0 ? [`Skill "Alpha Notes" (alpha-notes.md) matches this message; follow it:\nKeep section headings concise.`] : []),
        ...(i === 5 ? [`The user invoked skill "Zeta Review" (zeta-review.md, SHA-256 deadbeef) for this message.`] : []),
        ...(i % 5 === 0 ? [`These sources are stored only; their contents are NOT available to the model: "raw-${i}.bin".`] : []),
      ],
      routeNote: i % 2 === 0 ? 'The user named Google Drive. Answer with drive_* tools.' : '',
      // Simulate insertion-order jitter on skills & tools across turns.
      skills: i % 2 === 0 ? [skills[0], skills[1]] : [skills[1], skills[0]],
      tools: i % 2 === 0 ? [baseTools[0], baseTools[1], baseTools[2], baseTools[3]] : [baseTools[3], baseTools[2], baseTools[1], baseTools[0]],
    });
  }
  return { stableParts, turns };
}

test('flags default OFF and only enable on exact "1"', () => {
  for (const env of [{}, { NOEVIA_STABLE_SYSTEM_PREFIX: '' }, { NOEVIA_STABLE_SYSTEM_PREFIX: '0' }, { NOEVIA_STABLE_SYSTEM_PREFIX: 'false' }, { NOEVIA_STABLE_SYSTEM_PREFIX: 'true' }, { NOEVIA_STABLE_SYSTEM_PREFIX: 'yes' }, { NOEVIA_STABLE_SYSTEM_PREFIX: '2' }]) {
    assert.equal(prefix.stableSystemPrefixEnabled(env), false);
  }
  for (const env of [{}, { NOEVIA_STABLE_TOOL_SCHEMA: '' }, { NOEVIA_STABLE_TOOL_SCHEMA: '0' }, { NOEVIA_STABLE_TOOL_SCHEMA: 'false' }, { NOEVIA_STABLE_TOOL_SCHEMA: 'true' }, { NOEVIA_STABLE_TOOL_SCHEMA: 'yes' }, { NOEVIA_STABLE_TOOL_SCHEMA: '2' }]) {
    assert.equal(prefix.stableToolSchemaEnabled(env), false);
  }
  assert.equal(prefix.stableSystemPrefixEnabled({ NOEVIA_STABLE_SYSTEM_PREFIX: '1' }), true);
  for (const near of [' 1', '1 ', ' 1 ']) assert.equal(prefix.stableSystemPrefixEnabled({ NOEVIA_STABLE_SYSTEM_PREFIX: near }), false, JSON.stringify(near));
  assert.equal(prefix.stableToolSchemaEnabled({ NOEVIA_STABLE_TOOL_SCHEMA: '1' }), true);
  for (const near of [' 1', '1 ', ' 1 ']) assert.equal(prefix.stableToolSchemaEnabled({ NOEVIA_STABLE_TOOL_SCHEMA: near }), false, JSON.stringify(near));
});

test('attachDynamicContext preserves priority lead, string/array user content, and falls back when no trailing user message', () => {
  const res1 = prefix.attachDynamicContext(
    [{ role: 'system', content: 'S' }, { role: 'user', content: 'attached\n\nhello' }],
    ['D1', 'D2'],
    'hello',
  );
  assert.equal(res1.attached, true);
  assert.equal(res1.messages[0].content, 'S');
  assert.equal(res1.messages[1].content, `attached\n\n${prefix.DYNAMIC_CONTEXT_LEAD}\n\nD1\n\nD2\n\nhello`);

  const resArr = prefix.attachDynamicContext(
    [{ role: 'user', content: [{ type: 'text', text: 'look' }, { type: 'image_url', image_url: { url: 'data:image/png;base64,AA==' } }] }],
    ['D1'],
    'look',
  );
  assert.equal(resArr.attached, true);
  assert.equal(resArr.messages[0].content[0].text, `${prefix.DYNAMIC_CONTEXT_LEAD}\n\nD1`);
  assert.equal(resArr.messages[0].content[1].text, 'look');

  const noUser = prefix.attachDynamicContext([{ role: 'system', content: 'S' }, { role: 'assistant', content: 'A' }], ['D1'], 'hello');
  assert.equal(noUser.attached, false);
  assert.deepEqual(noUser.messages, [{ role: 'system', content: 'S' }, { role: 'assistant', content: 'A' }]);

  const emptyParts = prefix.attachDynamicContext([{ role: 'user', content: 'hello' }], ['', null], 'hello');
  assert.equal(emptyParts.attached, false);
});

test('stripDynamicPart removes solo or grouped dynamic blocks from user and system messages', () => {
  const solo = prefix.attachDynamicContext([{ role: 'system', content: 'SYS' }, { role: 'user', content: 'Ask' }], ['SKILL_BODY'], 'Ask').messages;
  const strippedSolo = prefix.stripDynamicPart(solo, 'SKILL_BODY');
  assert.equal(strippedSolo[1].content, 'Ask');
  assert.equal(strippedSolo[0].content, 'SYS');

  const grouped = prefix.attachDynamicContext([{ role: 'system', content: 'SYS' }, { role: 'user', content: 'Ask' }], ['EXCERPT', 'SKILL_BODY'], 'Ask').messages;
  const strippedGrouped = prefix.stripDynamicPart(grouped, 'SKILL_BODY');
  assert.equal(strippedGrouped[1].content, `${prefix.DYNAMIC_CONTEXT_LEAD}\n\nEXCERPT\n\nAsk`);

  const sysMsg = [{ role: 'system', content: 'SYS\n\nSKILL_BODY' }, { role: 'user', content: 'Ask' }];
  assert.equal(prefix.stripDynamicPart(sysMsg, 'SKILL_BODY')[0].content, 'SYS');
});

test('stripDynamicPart keeps DYNAMIC_CONTEXT_LEAD when removing first of multiple dynamic blocks and drops empty multimodal text parts', () => {
  // First of two dynamic blocks in string content (with and without explicit userMessage).
  const two = prefix.attachDynamicContext([{ role: 'system', content: 'SYS' }, { role: 'user', content: 'Run skill task' }], ['AUTO_SKILL', 'STORED_ONLY'], 'Run skill task').messages;
  assert.equal(
    prefix.stripDynamicPart(two, 'AUTO_SKILL', { userMessage: 'Run skill task' })[1].content,
    `${prefix.DYNAMIC_CONTEXT_LEAD}\n\nSTORED_ONLY\n\nRun skill task`,
  );
  assert.equal(
    prefix.stripDynamicPart(two, 'AUTO_SKILL')[1].content,
    `${prefix.DYNAMIC_CONTEXT_LEAD}\n\nSTORED_ONLY\n\nRun skill task`,
  );

  // Middle and last of three dynamic blocks.
  const three = prefix.attachDynamicContext([{ role: 'user', content: 'Ask' }], ['D1', 'D2', 'D3'], 'Ask').messages;
  assert.equal(
    prefix.stripDynamicPart(three, 'D2', { userMessage: 'Ask' })[0].content,
    `${prefix.DYNAMIC_CONTEXT_LEAD}\n\nD1\n\nD3\n\nAsk`,
  );
  assert.equal(
    prefix.stripDynamicPart(three, 'D3', { userMessage: 'Ask' })[0].content,
    `${prefix.DYNAMIC_CONTEXT_LEAD}\n\nD1\n\nD2\n\nAsk`,
  );

  // Solo block before multi-paragraph userMessage removes lead when userMessage is supplied.
  const multiPara = 'First paragraph\n\nSecond paragraph';
  const soloMultiPara = prefix.attachDynamicContext([{ role: 'user', content: multiPara }], ['AUTO_SKILL'], multiPara).messages;
  assert.equal(prefix.stripDynamicPart(soloMultiPara, 'AUTO_SKILL', { userMessage: multiPara })[0].content, multiPara);

  // Double attachDynamicContext sections (e.g. turnNotes attached before dynamicSysParts).
  const afterSys = prefix.attachDynamicContext([{ role: 'user', content: 'Ask' }], ['EXCERPT'], 'Ask').messages;
  const afterTurn = prefix.attachDynamicContext(afterSys, ['ROUTE_NOTE'], 'Ask').messages;
  assert.equal(
    prefix.stripDynamicPart(afterTurn, 'ROUTE_NOTE', { userMessage: 'Ask' })[0].content,
    `${prefix.DYNAMIC_CONTEXT_LEAD}\n\nEXCERPT\n\nAsk`,
  );

  // Multimodal array: solo block dropped completely instead of leaving { type: 'text', text: '' }.
  const arrSolo = prefix.attachDynamicContext([{ role: 'user', content: [{ type: 'text', text: 'look' }] }], ['AUTO_SKILL'], 'look').messages;
  assert.deepEqual(prefix.stripDynamicPart(arrSolo, 'AUTO_SKILL')[0].content, [{ type: 'text', text: 'look' }]);

  // Multimodal array: first of two blocks keeps DYNAMIC_CONTEXT_LEAD.
  const arrTwo = prefix.attachDynamicContext([{ role: 'user', content: [{ type: 'text', text: 'look' }] }], ['AUTO_SKILL', 'STORED_ONLY'], 'look').messages;
  assert.deepEqual(prefix.stripDynamicPart(arrTwo, 'AUTO_SKILL')[0].content, [
    { type: 'text', text: `${prefix.DYNAMIC_CONTEXT_LEAD}\n\nSTORED_ONLY` },
    { type: 'text', text: 'look' },
  ]);

  // Multimodal array: unrelated pre-existing empty text part is preserved.
  const arrUnrelated = [{ role: 'user', content: [{ type: 'text', text: '' }, { type: 'text', text: `${prefix.DYNAMIC_CONTEXT_LEAD}\n\nAUTO_SKILL` }, { type: 'text', text: 'look' }] }];
  assert.deepEqual(prefix.stripDynamicPart(arrUnrelated, 'AUTO_SKILL')[0].content, [
    { type: 'text', text: '' },
    { type: 'text', text: 'look' },
  ]);
});

test('attachDynamicContext handles trimmed trailing userMessage before falling back to index 0', () => {
  const res = prefix.attachDynamicContext(
    [{ role: 'user', content: 'attached context\n\nhello world  ' }],
    ['D1'],
    '  hello world',
  );
  assert.equal(res.attached, true);
  assert.equal(res.messages[0].content, `attached context\n\n${prefix.DYNAMIC_CONTEXT_LEAD}\n\nD1\n\nhello world  `);
});

test('canonicalizeValue preserves __proto__, constructor, and prototype as own keys without pollution', () => {
  const parsed = JSON.parse('{"__proto__":{"polluted":true,"z":2,"a":1},"constructor":{"name":"x"},"prototype":{"p":1},"a":{"type":"number"}}');
  const out = prefix.canonicalizeValue(parsed);
  assert.equal(Object.getPrototypeOf(out), Object.prototype);
  assert.equal(Object.prototype.hasOwnProperty.call(out, '__proto__'), true);
  assert.equal(Object.prototype.hasOwnProperty.call(out, 'constructor'), true);
  assert.equal(Object.prototype.hasOwnProperty.call(out, 'prototype'), true);
  assert.equal(out.polluted, undefined);
  assert.equal(({}).polluted, undefined);
  assert.equal(Object.prototype.polluted, undefined);
  assert.deepEqual(Object.getOwnPropertyDescriptor(out, '__proto__').value, { a: 1, polluted: true, z: 2 });
  assert.equal(
    JSON.stringify(out),
    '{"__proto__":{"a":1,"polluted":true,"z":2},"a":{"type":"number"},"constructor":{"name":"x"},"prototype":{"p":1}}',
  );

  // Also works through stabilizeTools on MCP-like tool schemas.
  const tool = JSON.parse('{"type":"function","function":{"name":"mcp_tool","parameters":{"type":"object","properties":{"__proto__":{"type":"string"},"a":{"type":"number"}}}}}');
  const stabilized = prefix.stabilizeTools([tool]);
  const props = stabilized[0].function.parameters.properties;
  assert.equal(Object.prototype.hasOwnProperty.call(props, '__proto__'), true);
  assert.equal(Object.getPrototypeOf(props), Object.prototype);
  assert.equal(JSON.stringify(stabilized[0]).includes('"__proto__"'), true);

  // Numeric-string key order is deterministic (ECMA-262 array indices first in numeric order).
  const numKeys = prefix.canonicalJsonString({ a: 1, '10': 2, '2': 3, '01': 4, '0': 5 });
  assert.equal(numKeys, '{"0":5,"2":3,"10":2,"01":4,"a":1}');
});

test('stabilizeTools sorts deterministically, canonicalizes nested keys, tie-breaks duplicates, and does not mutate input', () => {
  const tools = makeSyntheticTools();
  const snapshot = JSON.stringify(tools);
  const out = prefix.stabilizeTools(tools);
  assert.equal(JSON.stringify(tools), snapshot, 'input must not be mutated');
  assert.deepEqual(out.map((t) => t.function.name), ['create_note', 'get_current_time', 'read_project_file', 'web_search']);
  assert.deepEqual(Object.keys(out[0]), ['function', 'type']);
  assert.deepEqual(Object.keys(out[0].function), ['description', 'name', 'parameters']);
  assert.deepEqual(Object.keys(out[0].function.parameters), ['properties', 'required', 'type']);

  // Duplicate tool names tie-break by canonical JSON representation.
  const dupA = { type: 'function', function: { name: 'dup', description: 'b', parameters: { type: 'object', properties: {} } } };
  const dupB = { type: 'function', function: { name: 'dup', description: 'a', parameters: { type: 'object', properties: {} } } };
  assert.equal(
    prefix.canonicalJsonString(prefix.stabilizeTools([dupA, dupB])),
    prefix.canonicalJsonString(prefix.stabilizeTools([dupB, dupA])),
  );
  assert.equal(prefix.stabilizeTools([dupA, dupB])[0].function.description, 'a');
});

test('roundToolFields keeps tools and sends tool_choice: "none" on finalPass when stable=true; drops tools when stable=false', () => {
  const tools = makeSyntheticTools();
  const off = prefix.roundToolFields({ activeTools: tools, finalPass: true, stable: false });
  assert.deepEqual(off.outgoingTools, []);
  assert.deepEqual(off.fields, {});

  const on = prefix.roundToolFields({ activeTools: tools, finalPass: true, stable: true });
  assert.equal(on.outgoingTools.length, tools.length);
  assert.deepEqual(on.outgoingTools.map((t) => t.function.name), ['create_note', 'get_current_time', 'read_project_file', 'web_search']);
  assert.equal(on.fields.tool_choice, 'none');
  assert.deepEqual(on.fields.tools, on.outgoingTools);

  // When templateToolsOff is true or activeTools is empty, send neither tools nor tool_choice.
  const tplOff = prefix.roundToolFields({ activeTools: tools, templateToolsOff: true, finalPass: true, stable: true });
  assert.deepEqual(tplOff, { outgoingTools: [], fields: {} });
  const empty = prefix.roundToolFields({ activeTools: [], finalPass: true, stable: true });
  assert.deepEqual(empty, { outgoingTools: [], fields: {} });

  // Normal round preserves forceChoice.
  const forced = prefix.roundToolFields({
    activeTools: tools,
    finalPass: false,
    forceChoice: { tool_choice: { type: 'function', function: { name: 'web_search' } } },
    stable: true,
  });
  assert.deepEqual(forced.fields.tool_choice, { type: 'function', function: { name: 'web_search' } });
});

test('property test: 100 random permutations of tool order, nested object key order, skills, and equal-timestamp tasks yield byte-identical output', () => {
  const rand = rng(0x5eeda11);
  const baseTools = makeSyntheticTools();
  const baseSkills = [
    { file: 'b.md', name: 'B', description: 'b desc', version: '1' },
    { file: 'a.md', name: 'A', description: 'a desc', version: '1' },
    { file: 'c.md', name: 'C', description: 'c desc', version: '2' },
  ];
  const baseTasks = [
    { id: 't3', updatedAt: 1000, branch: 'feat/c', task: 'task c', status: 'done' },
    { id: 't1', updatedAt: 1000, branch: 'feat/a', task: 'task a', status: 'done' },
    { id: 't2', updatedAt: 1000, branch: 'feat/b', task: 'task b', status: 'running' },
    { id: 't0', updatedAt: 2000, branch: 'main', task: 'newest', status: 'done' },
  ];

  const refTools = prefix.canonicalJsonString(prefix.stabilizeTools(baseTools));
  const refSkills = JSON.stringify(prefix.stableSortSkills(baseSkills));
  const refTasks = JSON.stringify(prefix.sortTasksDeterministic(baseTasks));
  assert.equal(prefix.sortTasksDeterministic(baseTasks)[0].id, 't0');
  assert.deepEqual(prefix.sortTasksDeterministic(baseTasks).slice(1).map((t) => t.id), ['t1', 't2', 't3']);

  for (let i = 0; i < 100; i++) {
    const permTools = shuffle(baseTools, rand).map((t) => permuteObjectKeys(t, rand));
    const permSkills = shuffle(baseSkills, rand);
    const permTasks = shuffle(baseTasks, rand);
    assert.equal(prefix.canonicalJsonString(prefix.stabilizeTools(permTools)), refTools, `tool permutation ${i}`);
    assert.equal(JSON.stringify(prefix.stableSortSkills(permSkills)), refSkills, `skill permutation ${i}`);
    assert.equal(JSON.stringify(prefix.sortTasksDeterministic(permTasks)), refTasks, `task permutation ${i}`);
  }
});

test('golden snapshot: flags OFF keep legacy system-prompt layout and drop tools on finalPass', () => {
  const scenario = make10TurnScenario();
  const t1 = buildSyntheticChatRequest({
    stableSystemPrefix: false,
    stableToolSchema: false,
    stableParts: scenario.stableParts,
    dynamicParts: scenario.turns[0].dynamicParts,
    history: [],
    userMessage: scenario.turns[0].userMessage,
    tools: scenario.turns[0].tools,
    skills: scenario.turns[0].skills,
  });
  // System message contains dynamic parts in legacy mode.
  assert.ok(t1.body.messages[0].content.includes('Relevant knowledge-file excerpts'));
  assert.ok(t1.body.messages[0].content.includes('Source text was truncated'));
  assert.equal(t1.body.messages[1].content, scenario.turns[0].userMessage);
  assert.equal(
    sha256(t1.serialized),
    '08afe312b83856e3e45e4ce870e16dd6cbc71407d6a91bebb8430cc3d2756172',
    'flags-OFF golden snapshot changed unexpectedly',
  );

  // Legacy finalPass drops tools and rewrites capability block in system message.
  const fpOff = buildSyntheticChatRequest({
    stableSystemPrefix: false,
    stableToolSchema: false,
    stableParts: scenario.stableParts,
    dynamicParts: scenario.turns[0].dynamicParts,
    history: [],
    userMessage: scenario.turns[0].userMessage,
    tools: scenario.turns[0].tools,
    skills: scenario.turns[0].skills,
    finalPass: true,
  });
  assert.equal(fpOff.body.tools, undefined);
  assert.equal(fpOff.body.tool_choice, undefined);
  assert.ok(fpOff.body.messages[0].content.includes(runtimeIdentity.NO_TOOLS_LINE));
});

test('10-turn synthetic chat harness: flags ON keep system + tools + prior history byte-identical across every turn', () => {
  const scenario = make10TurnScenario();
  const runSeries = (on) => {
    const history = [];
    const results = [];
    for (let i = 0; i < scenario.turns.length; i++) {
      const turn = scenario.turns[i];
      const req = buildSyntheticChatRequest({
        stableSystemPrefix: on,
        stableToolSchema: on,
        stableParts: scenario.stableParts,
        dynamicParts: turn.dynamicParts,
        history,
        userMessage: turn.userMessage,
        tools: turn.tools,
        skills: turn.skills,
        routeNote: turn.routeNote,
      });
      results.push(req);
      history.push({ role: 'user', content: turn.userMessage });
      history.push({ role: 'assistant', content: turn.assistantReply });
    }
    return results;
  };

  const offReqs = runSeries(false);
  const onReqs = runSeries(true);

  const offSysSet = new Set(offReqs.map((r) => r.body.messages[0].content));
  const onSysSet = new Set(onReqs.map((r) => r.body.messages[0].content));
  assert.ok(offSysSet.size === 10, 'flags OFF mutates system message on every turn');
  assert.equal(onSysSet.size, 1, 'flags ON must keep system message byte-identical across all 10 turns');

  const offToolsSet = new Set(offReqs.map((r) => JSON.stringify(r.body.tools)));
  const onToolsSet = new Set(onReqs.map((r) => JSON.stringify(r.body.tools)));
  assert.equal(offToolsSet.size, 2, 'flags OFF alternates tool order');
  assert.equal(onToolsSet.size, 1, 'flags ON must keep tools JSON byte-identical across all 10 turns');

  // Verify dynamic context moved into the latest user turn, with full semantics preserved.
  for (let i = 0; i < scenario.turns.length; i++) {
    const userMsg = onReqs[i].body.messages[onReqs[i].body.messages.length - 1].content;
    assert.ok(userMsg.includes(prefix.DYNAMIC_CONTEXT_LEAD));
    assert.ok(userMsg.endsWith(scenario.turns[i].userMessage));
    for (const part of scenario.turns[i].dynamicParts) {
      assert.ok(userMsg.includes(part), `turn ${i + 1} dropped dynamic part`);
    }
    if (scenario.turns[i].routeNote) {
      assert.ok(userMsg.includes(scenario.turns[i].routeNote), `turn ${i + 1} dropped routeNote`);
    }
  }

  // Measure shared-prefix tokens (rendered prompt order) across adjacent turns (1->2 .. 9->10).
  const offShared = [];
  const onShared = [];
  const onRatios = [];
  for (let i = 0; i < 9; i++) {
    const offLcp = longestCommonPrefixTokens(offReqs[i].renderedPrompt, offReqs[i + 1].renderedPrompt);
    const onLcp = longestCommonPrefixTokens(onReqs[i].renderedPrompt, onReqs[i + 1].renderedPrompt);
    offShared.push(offLcp.shared);
    onShared.push(onLcp.shared);
    onRatios.push(onLcp.ratio);

    // Byte-exact prefix check up to the start of turn N's user message (since client history
    // does not replay ephemeral dynamic blocks, divergence starts at turn N's user turn).
    const marker = `<|im_start|>user\n${prefix.DYNAMIC_CONTEXT_LEAD}`;
    const expectedPrefixEnd = onReqs[i].renderedPrompt.lastIndexOf(marker);
    assert.ok(expectedPrefixEnd > 0);
    const lcpBytes = longestCommonPrefixBytes(onReqs[i].renderedPrompt, onReqs[i + 1].renderedPrompt);
    assert.ok(
      lcpBytes >= expectedPrefixEnd,
      `turn ${i + 1}->${i + 2}: shared bytes ${lcpBytes} < expected prefix end ${expectedPrefixEnd}`,
    );
  }

  const totalOffShared = offShared.reduce((a, b) => a + b, 0);
  const totalOnShared = onShared.reduce((a, b) => a + b, 0);
  assert.ok(totalOnShared > totalOffShared * 3, `expected large prefix gain: on=${totalOnShared} vs off=${totalOffShared}`);

  // Also check monotonic growth of shared prefix as history accumulates (ON) vs flat/broken (OFF).
  assert.ok(onShared[8] > onShared[0], `ON shared prefix should grow with history: ${onShared[0]} -> ${onShared[8]}`);

  console.log(
    JSON.stringify({
      harness: '10-turn-chat',
      offSharedTokensPerStep: offShared,
      onSharedTokensPerStep: onShared,
      offTotalSharedTokens: totalOffShared,
      onTotalSharedTokens: totalOnShared,
      onMinRatio: Number(Math.min(...onRatios).toFixed(4)),
      onMaxRatio: Number(Math.max(...onRatios).toFixed(4)),
      onTurn9To10SharedTokens: onShared[8],
      offTurn9To10SharedTokens: offShared[8],
    }),
  );
});

test('multi-round agent session harness: flags ON keep 100% byte-exact prefix across rounds 0, 1, 2, prefetch-drop, and finalPass', () => {
  const scenario = make10TurnScenario();
  const baseTools = scenario.turns[0].tools;
  const userMessage = 'Find synthetic spec, create note, and summarize.';
  const history = [
    { role: 'user', content: 'Earlier synthetic question.' },
    { role: 'assistant', content: 'Earlier synthetic answer.' },
  ];

  const runRounds = (on) => {
    const r0 = buildSyntheticChatRequest({
      stableSystemPrefix: on,
      stableToolSchema: on,
      stableParts: scenario.stableParts,
      dynamicParts: scenario.turns[0].dynamicParts,
      history,
      userMessage,
      tools: baseTools,
      skills: scenario.turns[0].skills,
    });
    const r1History = [
      ...history,
      { role: 'user', content: r0.body.messages[r0.body.messages.length - 1].content },
      { role: 'assistant', content: null, tool_calls: [{ id: 'c1', type: 'function', function: { name: 'web_search', arguments: '{"query":"synth"}' } }] },
      { role: 'tool', tool_call_id: 'c1', content: 'Synthetic search result: item alpha version 2. '.repeat(20) },
    ];
    // For round 1/2/finalPass, dynamic context is already in r1History's user message.
    const buildFollowup = (msgs, opts = {}) => {
      const roundTools = prefix.roundToolFields({
        activeTools: opts.dropSearchTools && !on
          ? baseTools.filter((t) => !/search|extract/i.test(t.function.name))
          : (on ? prefix.stabilizeTools(baseTools) : baseTools),
        finalPass: !!opts.finalPass,
        stable: on,
      });
      const outMsgs = runtimeIdentity.syncCapabilityInMessages(msgs, roundTools.outgoingTools);
      const body = {
        model: 'synthetic-qwen-35b',
        max_tokens: 1024,
        stream: true,
        ...roundTools.fields,
        messages: outMsgs,
      };
      return { body, serialized: JSON.stringify(body), renderedPrompt: renderPromptOrder(body) };
    };

    const sys0 = r0.body.messages[0];
    const r1 = buildFollowup([sys0, ...r1History], { dropSearchTools: true });
    const r2History = [
      ...r1History,
      { role: 'assistant', content: null, tool_calls: [{ id: 'c2', type: 'function', function: { name: 'create_note', arguments: '{"title":"T","body":"B"}' } }] },
      { role: 'tool', tool_call_id: 'c2', content: 'Created synthetic note id=note-1.' },
    ];
    const r2 = buildFollowup([sys0, ...r2History], { dropSearchTools: true });
    const fp = buildFollowup([sys0, ...r2History, { role: 'user', content: 'Write the final answer from the tool results above.' }], { finalPass: true, dropSearchTools: true });
    return { r0, r1, r2, fp };
  };

  const off = runRounds(false);
  const on = runRounds(true);

  // Flags OFF: round 0 -> round 1 (dropSearchTools) AND round 2 -> finalPass bust prefix before system/history!
  const offR0ToR1 = longestCommonPrefixTokens(off.r0.renderedPrompt, off.r1.renderedPrompt);
  const offR2ToFp = longestCommonPrefixTokens(off.r2.renderedPrompt, off.fp.renderedPrompt);
  assert.ok(offR0ToR1.ratio < 0.5, `expected OFF prefetch-drop to bust prefix, got ${offR0ToR1.ratio}`);
  assert.ok(offR2ToFp.ratio < 0.1, `expected OFF finalPass to bust prefix, got ${offR2ToFp.ratio}`);

  // Flags ON: every round's rendered prompt starts with the EXACT previous round's bytes up to <|im_end|>!
  for (const [label, prev, next] of [
    ['r0->r1', on.r0, on.r1],
    ['r1->r2', on.r1, on.r2],
    ['r2->finalPass', on.r2, on.fp],
  ]) {
    assert.ok(
      next.renderedPrompt.startsWith(prev.renderedPrompt),
      `${label}: next round rendered prompt must start with exact bytes of previous round`,
    );
    const lcp = longestCommonPrefixTokens(prev.renderedPrompt, next.renderedPrompt);
    assert.equal(lcp.ratio, 1, `${label}: expected 100% shared prefix of previous round`);
  }

  // Raw JSON check: tools key is identical across all rounds, and finalPass sets tool_choice: "none".
  assert.equal(JSON.stringify(on.fp.body.tools), JSON.stringify(on.r0.body.tools));
  assert.equal(on.fp.body.tool_choice, 'none');
  assert.equal(on.fp.body.messages[0].content, on.r0.body.messages[0].content);

  // Raw serialized JSON body prefix up to the closing bracket of previous round's messages array:
  const closingSuffix = ']}';
  assert.ok(on.r0.serialized.endsWith(closingSuffix));
  const r0BodyPrefix = on.r0.serialized.slice(0, -closingSuffix.length);
  assert.ok(
    on.r1.serialized.startsWith(r0BodyPrefix),
    'r1 raw serialized JSON must start with exact bytes of r0 up to new message',
  );

  console.log(
    JSON.stringify({
      harness: 'multi-round-agent',
      offR0ToR1Ratio: Number(offR0ToR1.ratio.toFixed(4)),
      offR2ToFpRatio: Number(offR2ToFp.ratio.toFixed(4)),
      onR0ToR1Ratio: 1,
      onR1ToR2Ratio: 1,
      onR2ToFpRatio: 1,
      onFinalPassTokensMatched: longestCommonPrefixTokens(on.r2.renderedPrompt, on.fp.renderedPrompt).shared,
      offFinalPassTokensMatched: offR2ToFp.shared,
    }),
  );
});

test('#4425: a cycle through an array is refused, a repeated array is not a cycle', () => {
  const cycle = [];
  cycle.push(cycle);
  assert.throws(() => prefix.canonicalizeValue(cycle), TypeError);
  const obj = { list: [] };
  obj.list.push(obj);
  assert.throws(() => prefix.canonicalizeValue(obj), TypeError);
  const shared = ['a'];
  assert.deepEqual(prefix.canonicalizeValue({ x: shared, y: shared }), { x: ['a'], y: ['a'] });
});

test('#4425: stripping the only block after the trimmed fallback leaves no lead behind', () => {
  const userMessage = '  hello there  ';
  const { messages, attached } = prefix.attachDynamicContext([{ role: 'user', content: 'hello there\n' }], ['BLOCK'], userMessage);
  assert.equal(attached, true);
  const out = prefix.stripDynamicPart(messages, 'BLOCK', { userMessage });
  assert.equal(out[0].content, 'hello there\n');
});

test('#4425: with stable off the tools keep the order they came in', () => {
  const tools = [{ type: 'function', function: { name: 'zeta' } }, { type: 'function', function: { name: 'alpha' } }];
  const { outgoingTools, fields } = prefix.roundToolFields({ activeTools: tools, stable: false });
  assert.deepEqual(outgoingTools.map((t) => t.function.name), ['zeta', 'alpha']);
  assert.equal(fields.tools, tools);
});

test('#4425: tasks that differ only by id are ordered by id', () => {
  const task = (id) => ({ id, updatedAt: 5, branch: 'b', task: 't', status: 's' });
  assert.deepEqual(prefix.sortTasksDeterministic([task('b'), task('c'), task('a')]).map((t) => t.id), ['a', 'b', 'c']);
});

test('#4425: an edit to a message reaches text parts too, and nothing else', () => {
  const drop = (t) => t.replace('HINT', '');
  const image = { type: 'image_url', image_url: { url: 'data:HINT' } };
  assert.equal(prefix.mapMessageText({ role: 'user', content: 'aHINTb' }, drop).content, 'ab');
  assert.deepEqual(prefix.mapMessageText({ role: 'user', content: [{ type: 'text', text: 'aHINT' }, image] }, drop).content,
    [{ type: 'text', text: 'a' }, image]);
  const call = { role: 'assistant', content: null };
  assert.equal(prefix.mapMessageText(call, drop), call);
});
