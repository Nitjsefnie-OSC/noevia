'use strict';
// #4031: Node twin of rs/crates/chat-turn/src/identity.rs (re-exported by chat-prepare::identity).
// Derives the turn capability/tool manifest strictly from the actual bound tool list and keeps it
// synchronized with the FINAL per-request tool list (after template rejection, prefetch drops, and
// more_tools widening).

const ASSISTANT = 'Novie';

const IDENTITY_ANCHOR =
  'When the owner states a fact about their own setup, believe it.\n';

const TOOLS_LINE =
  "You have only the tools explicitly provided in this turn. When an answer depends on current events, facts you are unsure about, or anything a provided tool can look up, use the tools first, without asking for permission. Do not argue about facts you can check: check them, then answer. If a check proves you wrong, say so once and move on. When you need multiple independent read or search calls, emit them together in one turn so they can run in parallel. Unless a tool provided in this turn does it, do not claim you can run code, execute shell commands, or access files on the owner's computer. Never claim a tool that is not provided, and never invent tool calls or results.";

const NO_TOOLS_LINE =
  "No tools are available in this turn, so you cannot open anything beyond what is shown in this conversation. Do not claim you can run code, execute shell commands, access other files on the owner's computer, or search the web, and never invent tool results.";

const NO_CODE_EXEC_LINE =
  'No code-execution or shell tool is bound for this turn: you can write code, but you cannot execute code, run tests, or run shell commands.';

const EXEC_CATEGORIES = new Set([
  'shell', 'os_actions', 'edit', 'edit_workspace', 'execute', 'execute_command',
  'code_execution', 'code_exec', 'terminal', 'run_command',
]);

const NON_EXEC_CATEGORIES = new Set([
  'read', 'read_workspace', 'read_repository', 'search', 'fetch', 'think',
  'network', 'web', 'storage', 'calendar', 'contacts', 'notes',
  'memory', 'time', 'diary', 'none', 'switch_mode',
]);

const PLAUSIBLE_EXEC_TOKENS = new Set([
  'exec', 'execute', 'execution', 'executor', 'runner', 'shell', 'bash', 'zsh', 'sh',
  'cmd', 'command', 'commands', 'terminal', 'tty', 'pty', 'repl',
  'interpreter', 'python', 'python3', 'py', 'node', 'nodejs',
  'deno', 'bun', 'ruby', 'perl', 'powershell', 'pwsh', 'eval',
  'script', 'scripts', 'subprocess', 'sandbox', 'jupyter', 'notebook',
  'compile', 'compiler',
]);

const EXEC_ACTION_VERBS = new Set(['run', 'spawn', 'launch']);
const EXEC_ACTION_TARGETS = new Set([
  'code', 'vm', 'container', 'docker', 'test', 'tests', 'process', 'program',
  'binary', 'cli', 'js', 'javascript', 'ts', 'typescript', 'snippet', 'snippets', 'cell',
]);

const EXEC_DESCRIPTION_RE =
  /\b(?:execut(?:e[sd]?|ing)|run(?:s|ning)?|eval(?:uat(?:e[sd]?|ing)|s)?)(?:\s+(?:a|an|the|any|unit|arbitrary|custom|local|remote|sandboxed|isolated|inline|user|provided|interactive|integration|automated))*\s+(?:python|javascript|typescript|js|ts|code|snippets?|scripts?|shell|bash|commands?|programs?|tests?)(?:\s+(?:snippets?|scripts?|code|commands?|tests?|files?))?\b|\b(?:python|javascript|typescript|code)\s+(?:repl|interpreter|sandbox|runner|executor)\b|\b(?:shell|bash|terminal|command[- ]line)\s+(?:access|execution|runner|tool|commands?)\b/i;

function clean(value) {
  if (typeof value !== 'string') return null;
  const t = value.trim();
  if (!t || /[\u0000-\u001f\u007f`]/.test(t)) return null;
  return Array.from(t).slice(0, 80).join('');
}

function nameTokens(name) {
  if (typeof name !== 'string') return [];
  const chars = Array.from(name);
  const tokens = [];
  let cur = '';
  for (let i = 0; i < chars.length; i += 1) {
    const ch = chars[i];
    if (!/[A-Za-z0-9]/.test(ch)) {
      if (cur) { tokens.push(cur); cur = ''; }
      continue;
    }
    if (cur && /[A-Z]/.test(ch)) {
      const prev = i > 0 ? chars[i - 1] : '';
      const next = i + 1 < chars.length ? chars[i + 1] : '';
      const camel = /[a-z0-9]/.test(prev);
      const acronym = /[A-Z]/.test(prev) && /[a-z]/.test(next);
      if (camel || acronym) {
        tokens.push(cur);
        cur = '';
      }
    }
    cur += ch.toLowerCase();
  }
  if (cur) tokens.push(cur);
  return tokens;
}

function declaredCategory(tool) {
  if (!tool || typeof tool !== 'object') return null;
  const candidates = [
    tool.category,
    tool.kind,
    tool.function?.category,
    tool.function?.kind,
    tool.annotations?.category,
    tool.annotations?.kind,
    tool.metadata?.category,
    tool.metadata?.kind,
    tool['x-noevia-category'],
    tool.x_noevia_category,
  ];
  for (const c of candidates) {
    const s = clean(c);
    if (s) return s;
  }
  return null;
}

function boundToolsFromSchemas(tools) {
  if (!Array.isArray(tools)) return [];
  const out = [];
  const seen = new Set();
  for (const tool of tools) {
    const name = clean(tool?.function?.name);
    if (!name || name === 'more_tools' || seen.has(name)) continue;
    seen.add(name);
    const category = declaredCategory(tool);
    const desc = typeof tool?.function?.description === 'string' ? tool.function.description.trim() : '';
    out.push({ name, category, description: desc || null });
  }
  return out;
}

function toolNames(tools) {
  return boundToolsFromSchemas(tools).map((t) => t.name);
}

function normalizeBoundTool(entry) {
  if (typeof entry === 'string') {
    const name = clean(entry);
    return name ? { name, category: null, description: null } : null;
  }
  if (!entry || typeof entry !== 'object') return null;
  const name = clean(entry.name);
  if (!name) return null;
  const category = clean(entry.category ?? entry.kind);
  const desc = typeof entry.description === 'string' ? entry.description.trim() : '';
  return { name, category, description: desc || null };
}

function couldExecuteTool(entry) {
  const tool = normalizeBoundTool(entry);
  if (!tool) return false;
  if (tool.category) {
    const lower = tool.category.trim().toLowerCase();
    if (EXEC_CATEGORIES.has(lower)) return true;
    if (NON_EXEC_CATEGORIES.has(lower)) return false;
    return true;
  }
  const tokens = nameTokens(tool.name);
  if (
    tokens.some((tok) => PLAUSIBLE_EXEC_TOKENS.has(tok)) ||
    (tokens.some((tok) => EXEC_ACTION_VERBS.has(tok)) &&
      tokens.some((tok) => EXEC_ACTION_TARGETS.has(tok)))
  ) {
    return true;
  }
  if (tool.description && EXEC_DESCRIPTION_RE.test(tool.description)) {
    return true;
  }
  return false;
}

function hasCodeExecutionTool(tools) {
  if (!Array.isArray(tools)) return false;
  return tools.some((t) => couldExecuteTool(t));
}

function toolsCapabilityBlock(toolsOffered, boundTools = []) {
  const bound = [];
  const seen = new Set();
  for (const raw of Array.isArray(boundTools) ? boundTools : []) {
    const tool = normalizeBoundTool(raw);
    if (!tool || tool.name === 'more_tools' || seen.has(tool.name)) continue;
    seen.add(tool.name);
    bound.push(tool);
  }
  if (bound.length > 0) {
    let text = `Tools bound for this turn: ${bound.map((t) => t.name).join(', ')}.\n${TOOLS_LINE}`;
    if (!hasCodeExecutionTool(bound)) {
      text += `\n${NO_CODE_EXEC_LINE}`;
    }
    return text;
  }
  if (toolsOffered) {
    return `${TOOLS_LINE}\n${NO_CODE_EXEC_LINE}`;
  }
  return NO_TOOLS_LINE;
}

function part({ model = null, local = false, machine = null, providerLabel = null, toolsOffered = false, boundTools = [] } = {}) {
  const cleanModel = clean(model);
  const lines = [`You are ${ASSISTANT}, the owner's personal AI partner living inside Noevia.`];
  let whereLine = null;
  if (local) {
    const cleanMachine = clean(machine);
    const on = cleanMachine
      ? `running locally on the owner's own computer (${cleanMachine})`
      : "running locally on the owner's own computer";
    whereLine = cleanModel
      ? `This conversation is answered by the model \`${cleanModel}\`, ${on}. You are not a cloud service.`
      : `This conversation is answered by a model ${on}. You are not a cloud service.`;
  } else {
    const cleanProvider = clean(providerLabel);
    if (cleanModel && cleanProvider) {
      whereLine = `This conversation is answered by the model \`${cleanModel}\` through the provider ${cleanProvider}.`;
    } else if (cleanModel) {
      whereLine = `This conversation is answered by the model \`${cleanModel}\`.`;
    } else if (cleanProvider) {
      whereLine = `This conversation is answered through the provider ${cleanProvider}.`;
    }
  }
  if (whereLine) {
    lines.push(whereLine);
    lines.push('When asked about yourself or your setup, use these facts.');
  }
  lines.push('When the owner states a fact about their own setup, believe it.');
  return `${lines.join(' ')}\n${toolsCapabilityBlock(toolsOffered, boundTools)}`;
}

function looksLikeCapabilityBlock(slice) {
  return (
    slice.startsWith('Tools bound for this turn: ') ||
    slice.startsWith(TOOLS_LINE) ||
    slice.startsWith(NO_TOOLS_LINE)
  );
}

function syncCapabilityInText(systemText, finalTools = []) {
  if (typeof systemText !== 'string') return null;
  const anchorPos = systemText.indexOf(IDENTITY_ANCHOR);
  if (anchorPos === -1) return null;
  const start = anchorPos + IDENTITY_ANCHOR.length;
  const sep = systemText.indexOf('\n\n', start);
  const end = sep === -1 ? systemText.length : sep;
  const current = systemText.slice(start, end);
  if (!looksLikeCapabilityBlock(current)) return null;
  const toolsArr = Array.isArray(finalTools) ? finalTools : [];
  const bound = boundToolsFromSchemas(toolsArr);
  const replacement = toolsCapabilityBlock(toolsArr.length > 0, bound);
  if (current === replacement) return null;
  return systemText.slice(0, start) + replacement + systemText.slice(end);
}

function syncCapabilityInMessages(messages, finalTools = []) {
  if (!Array.isArray(messages)) return messages;
  let changed = false;
  const out = messages.map((m) => {
    if (changed || !m || m.role !== 'system' || typeof m.content !== 'string') return m;
    const updated = syncCapabilityInText(m.content, finalTools);
    if (updated === null) return m;
    changed = true;
    return { ...m, content: updated };
  });
  return changed ? out : messages;
}

module.exports = {
  ASSISTANT,
  IDENTITY_ANCHOR,
  TOOLS_LINE,
  NO_TOOLS_LINE,
  NO_CODE_EXEC_LINE,
  boundToolsFromSchemas,
  toolNames,
  couldExecuteTool,
  hasCodeExecutionTool,
  toolsCapabilityBlock,
  part,
  syncCapabilityInText,
  syncCapabilityInMessages,
};
