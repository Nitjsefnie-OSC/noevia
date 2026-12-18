'use strict';
// #4031: Node twin of rs/crates/chat-prepare/src/identity.rs.
// Derives the turn's capability/tool manifest strictly from the actual bound tool list so the model
// knows which tools exist for THIS turn (and plainly states when no code-execution/shell tool is bound).

const ASSISTANT = 'Noevia';

const TOOLS_LINE =
  "You have only the tools explicitly provided in this turn. When an answer depends on current events, facts you are unsure about, or anything a provided tool can look up, use the tools first, without asking for permission. Do not argue about facts you can check: check them, then answer. If a check proves you wrong, say so once and move on. When you need multiple independent read or search calls, emit them together in one turn so they can run in parallel. Unless a tool provided in this turn does it, do not claim you can run code, execute shell commands, or access files on the owner's computer. Never claim a tool that is not provided, and never invent tool calls or results.";

const NO_TOOLS_LINE =
  "No tools are available in this turn, so you cannot open anything beyond what is shown in this conversation. Do not claim you can run code, execute shell commands, access other files on the owner's computer, or search the web, and never invent tool results.";

const NO_CODE_EXEC_LINE =
  'No code-execution or shell tool is bound for this turn: you can write code, but you cannot execute code, run tests, or run shell commands.';

const CODE_EXEC_EXACT = new Set([
  'execute_code', 'run_code', 'run_python', 'python', 'python_exec', 'code_exec', 'code_interpreter',
  'shell', 'exec', 'bash', 'sh', 'run_command', 'run_shell', 'shell_exec', 'terminal',
]);

const CODE_EXEC_SUFFIXES = [
  '_execute_code', '_run_code', '_run_python', '_python_exec', '_code_exec',
  '_run_command', '_run_shell', '_shell_exec',
];

function clean(value) {
  if (typeof value !== 'string') return null;
  const t = value.trim();
  if (!t || /[\u0000-\u001f\u007f`]/.test(t)) return null;
  return Array.from(t).slice(0, 80).join('');
}

function toolNames(tools) {
  if (!Array.isArray(tools)) return [];
  const out = [];
  for (const tool of tools) {
    const name = clean(tool?.function?.name);
    if (!name || name === 'more_tools' || out.includes(name)) continue;
    out.push(name);
  }
  return out;
}

function hasCodeExecutionTool(names) {
  if (!Array.isArray(names)) return false;
  return names.some((raw) => {
    if (typeof raw !== 'string') return false;
    const lower = raw.trim().toLowerCase();
    return CODE_EXEC_EXACT.has(lower) || CODE_EXEC_SUFFIXES.some((s) => lower.endsWith(s));
  });
}

function part({ model = null, local = false, machine = null, providerLabel = null, toolsOffered = false, boundTools = [] } = {}) {
  const cleanModel = clean(model);
  const lines = [`You are ${ASSISTANT}, the owner's personal assistant.`];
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
  lines.push("When the owner states a fact about their own setup, believe it.");
  let text = `${lines.join(' ')}\n`;
  const bound = [];
  for (const raw of Array.isArray(boundTools) ? boundTools : []) {
    const name = clean(raw);
    if (name && name !== 'more_tools' && !bound.includes(name)) bound.push(name);
  }
  if (bound.length > 0) {
    text += `Tools bound for this turn: ${bound.join(', ')}.\n`;
    text += TOOLS_LINE;
    if (!hasCodeExecutionTool(bound)) {
      text += `\n${NO_CODE_EXEC_LINE}`;
    }
  } else if (toolsOffered) {
    text += TOOLS_LINE;
  } else {
    text += NO_TOOLS_LINE;
  }
  return text;
}

module.exports = { ASSISTANT, TOOLS_LINE, NO_TOOLS_LINE, NO_CODE_EXEC_LINE, toolNames, hasCodeExecutionTool, part };
